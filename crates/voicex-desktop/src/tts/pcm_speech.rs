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
            piece_limit_for(request.piece_limit, Self::MAX_CHARS),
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
            piece_limit_for(request.piece_limit, Self::MAX_CHARS),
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
        Ok(())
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
