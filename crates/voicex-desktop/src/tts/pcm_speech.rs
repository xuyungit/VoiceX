//! One prepared voice for playback and file export. Both consume the same
//! 24 kHz mono PCM stream, with exactly one channel per caption piece.
use super::{
    CancelToken, CloudStreamError, TtsError, TtsRequest,
    cloud_backend::CloudRead,
    cloud_http_client,
    cloud_playback::{self, PCM_RATE, PcmConverter},
    piece::{PieceSink, collect_piece},
    piece_limit_for, split_for_backend,
};
use std::sync::{Arc, mpsc};

pub(super) trait PcmSpeech: Send + Sized + 'static {
    const MAX_CHARS: usize;
    const THREAD: &'static str;
    fn max_chars(&self) -> usize {
        Self::MAX_CHARS
    }
    fn finish(&mut self) -> impl Future<Output = ()> + Send {
        std::future::ready(())
    }
    fn stream(
        &mut self,
        client: &reqwest::Client,
        text: &str,
        tx: &mpsc::Sender<Vec<u8>>,
        token: &CancelToken,
        captions: Option<(&CloudRead, usize)>,
    ) -> impl Future<Output = Result<bool, String>> + Send;

    fn play(
        mut self,
        request: TtsRequest,
        token: CancelToken,
        read: Arc<CloudRead>,
    ) -> Result<(), TtsError> {
        let client = cloud_http_client().map_err(TtsError::Backend)?;
        let pieces = read.split(
            &request.text,
            piece_limit_for(request.piece_limit, self.max_chars()),
        );
        let gain = request.volume.unwrap_or(1.);
        let tx = read.spawn(
            &token,
            Self::THREAD,
            "failed to spawn playback",
            move |rx, token, read| cloud_playback::run_pcm(rx, gain, token, read),
        )?;
        crate::runtime::spawn(async move {
            for (index, piece) in pieces.iter().enumerate() {
                let Some(piece_tx) = CloudRead::open_piece(&tx, &token) else {
                    break;
                };
                let captions = request.piece_limit.map(|_| (read.as_ref(), index));
                let result = self
                    .stream(&client, piece, &piece_tx, &token, captions)
                    .await;
                if !read.finish_piece(piece_tx, result) {
                    break;
                }
            }
            drop(tx);
            if !token.is_cancelled() {
                self.finish().await;
            }
        });
        Ok(())
    }

    async fn render(
        mut self,
        request: &TtsRequest,
        token: &CancelToken,
        sink: &mut PieceSink<'_>,
    ) -> Result<(), String> {
        let client = cloud_http_client()?;
        let pieces = split_for_backend(
            &request.text,
            piece_limit_for(request.piece_limit, self.max_chars()),
        );
        for (index, piece) in pieces.iter().enumerate() {
            let (tx, rx) = mpsc::channel();
            let result = self.stream(&client, piece, &tx, token, None).await;
            drop(tx);
            let pcm = collect_piece(result, rx)?;
            let mp3 =
                crate::audio::mp3::encode_mono(&pcm, PCM_RATE, mp3lame_encoder::Bitrate::Kbps96)?;
            sink(index, pieces.len(), piece, mp3)?;
        }
        self.finish().await;
        Ok(())
    }
}

/// Both APIs return little-endian mono samples without a container. Deepgram
/// omits the channel count in audio/l16, AssemblyAI declares it in audio/pcm.
pub(super) async fn stream_raw_pcm(
    mut response: reqwest::Response,
    mime: &str,
    speed: f32,
    tx: &mpsc::Sender<Vec<u8>>,
    token: &CancelToken,
) -> Result<bool, CloudStreamError> {
    let mut format = response
        .headers()
        .get("Content-Type")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("")
        .split(';')
        .map(str::trim);
    let mut mono = mime == "audio/l16";
    let mut rate = None;
    if format.next() == Some(mime) {
        for param in format {
            if let Some(value) = param.strip_prefix("rate=") {
                rate = value.parse().ok();
            } else if let Some(value) = param.strip_prefix("channels=") {
                mono = value == "1";
            }
        }
    }
    if !mono || rate != Some(PCM_RATE) {
        return Err(CloudStreamError::response(
            "Unexpected speech PCM format".into(),
            false,
        ));
    }
    let mut pcm = RawPcm::new(speed, tx);
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| CloudStreamError::stream(e, pcm.bytes > 0))?
    {
        if token.is_cancelled() || !pcm.push(&chunk)? {
            return Ok(false);
        }
    }
    pcm.finish()
}

pub(super) struct RawPcm<'a> {
    tx: &'a mpsc::Sender<Vec<u8>>,
    tempo: Option<Tempo>,
    bytes: usize,
}

impl<'a> RawPcm<'a> {
    pub(super) fn new(speed: f32, tx: &'a mpsc::Sender<Vec<u8>>) -> Self {
        Self {
            tx,
            tempo: (speed != 1.).then(|| Tempo::new(speed)),
            bytes: 0,
        }
    }

    pub(super) fn push(&mut self, chunk: &[u8]) -> Result<bool, CloudStreamError> {
        self.bytes += chunk.len();
        match &mut self.tempo {
            Some(t) => t.process(Some(chunk), self.tx),
            None => Ok(self.tx.send(chunk.to_vec()).is_ok()),
        }
    }

    pub(super) fn finish(self) -> Result<bool, CloudStreamError> {
        if self.bytes == 0 || self.bytes % 2 != 0 {
            return Err(CloudStreamError::response(
                "Empty or incomplete speech PCM".into(),
                self.bytes > 0,
            ));
        }
        match self.tempo {
            Some(mut t) => t.process(None, self.tx),
            None => Ok(true),
        }
    }
}

/// Both streaming providers put one JSON payload on each SSE data line.
/// HTTP reads can end mid-codepoint or contain several complete events.
pub(super) struct SpeechEvents {
    response: reqwest::Response,
    buffer: Vec<u8>,
    offset: usize,
}

impl SpeechEvents {
    pub fn new(response: reqwest::Response) -> Self {
        Self {
            response,
            buffer: Vec::new(),
            offset: 0,
        }
    }

    pub async fn next(&mut self, emitted: bool) -> Result<serde_json::Value, CloudStreamError> {
        loop {
            while let Some(len) = self.buffer[self.offset..].iter().position(|b| *b == b'\n') {
                let line = &self.buffer[self.offset..self.offset + len];
                self.offset += len + 1;
                if let Some(data) = line.strip_prefix(b"data:") {
                    return serde_json::from_slice(data).map_err(|_| {
                        CloudStreamError::response("Invalid speech event".into(), emitted)
                    });
                }
            }
            self.buffer.drain(..self.offset);
            self.offset = 0;
            let chunk = self
                .response
                .chunk()
                .await
                .map_err(|e| CloudStreamError::stream(e, emitted))?
                .ok_or_else(|| {
                    CloudStreamError::response(
                        "Speech stream disconnected before completion".into(),
                        emitted,
                    )
                })?;
            self.buffer.extend_from_slice(&chunk);
        }
    }
}

/// Local pitch-preserving speed control. Drain the last window at each piece boundary.
pub(super) struct Tempo {
    engine: wsola::TimeStretch,
    converter: PcmConverter,
    input: Vec<f32>,
    output: Vec<f32>,
}

impl Tempo {
    pub(super) fn new(speed: f32) -> Self {
        let mut engine =
            wsola::TimeStretch::new(PCM_RATE.try_into().unwrap(), 1u16.try_into().unwrap())
                .unwrap();
        engine.set_tempo(speed);
        let output = vec![0.; engine.min_output_buff_size() * 8];
        Self {
            engine,
            converter: PcmConverter::new(),
            input: Vec::new(),
            output,
        }
    }
    pub(super) fn process(
        &mut self,
        bytes: Option<&[u8]>,
        tx: &mpsc::Sender<Vec<u8>>,
    ) -> Result<bool, CloudStreamError> {
        if let Some(chunk) = bytes {
            self.converter.process(chunk, &mut self.input);
            self.engine.push(&self.input);
        } else {
            self.engine.set_draining();
        }
        loop {
            let n = match self.engine.pull(&mut self.output) {
                Ok(n) => n,
                Err(wsola::Error::NotEnoughInput) => return Ok(true),
                Err(e) => return Err(CloudStreamError::response(e.to_string(), true)),
            };
            let pcm = self.output[..n]
                .iter()
                .flat_map(|v| ((*v * 32768.) as i16).to_le_bytes())
                .collect();
            if tx.send(pcm).is_err() {
                return Ok(false);
            }
            if n < self.output.len() {
                return Ok(true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn raw_speech_checks_format_and_complete_samples() {
        let token = crate::tts::SessionSlot::default().claim();
        for (mime, params, bytes, valid) in [
            ("audio/l16", ";rate=24000", 2, true),
            ("audio/pcm", "; rate=24000; channels=1", 2, true),
            ("audio/pcm", ";rate=24000", 2, false),
            ("audio/l16", ";rate=24000;channels=2", 2, false),
            ("audio/l16", ";rate=16000", 2, false),
            ("audio/l16", ";rate=24000", 1, false),
            ("audio/l16", ";rate=24000", 0, false),
        ] {
            let response = http::Response::builder()
                .header("content-type", format!("{mime}{params}"))
                .body(reqwest::Body::from(vec![1; bytes]))
                .unwrap();
            let (tx, rx) = mpsc::channel();
            let result = stream_raw_pcm(response.into(), mime, 1., &tx, &token).await;
            if valid {
                assert!(result.unwrap());
                assert_eq!(rx.try_recv().unwrap(), [1, 1]);
            } else {
                assert_eq!(result.unwrap_err().audio_emitted, bytes == 1);
            }
        }
    }
}
