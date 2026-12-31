//! https://www.assemblyai.com/docs/tts/api-reference/http-api/create-speech
use super::{
    AppSettings, CancelToken, CloudStreamError, TtsError, TtsRequest, TtsVoice,
    cloud_backend::{CloudProvider, CloudRead, ReadSlot},
    cloud_playback::{PCM_RATE, PcmConverter},
    pcm_speech::{PcmSpeech, SpeechEvents},
    piece::{PieceSink, require_api_key},
    retry_cloud_stream,
    voice::PROVIDER_ASSEMBLYAI,
};
mod captions;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use captions::Captions;
use serde_json::{Value, json};
use std::{
    sync::{Arc, mpsc},
    time::Duration,
};
use voicex_core::settings::{ASSEMBLYAI_VOICES, services::assembly_region};

pub(super) const MODEL: &str = "assemblyai-tts-1-1";

pub(super) struct Backend {
    reads: ReadSlot,
    key: String,
    region: String,
    language: String,
}

impl Backend {
    pub(super) fn new(s: &AppSettings) -> Self {
        // ASR and TTS may be bound to different accounts and different zones.
        let region = s
            .services
            .bound("tts:assemblyai")
            .map_or(&s.assemblyai_region, |a| &a.access.resource);
        Self {
            reads: ReadSlot::default(),
            key: s.speech_key("tts:assemblyai").trim().into(),
            region: region.clone(),
            language: s.assemblyai_tts_language.clone(),
        }
    }
    pub(super) fn prepare(&self, req: &TtsRequest) -> Result<Speech, String> {
        require_api_key(&self.key)?;
        let region = assembly_region(&self.region).ok_or("Invalid AssemblyAI region")?;
        let voice = req.voice.as_ref().unwrap_or(&ASSEMBLYAI_VOICES[0].id);
        let selected = ASSEMBLYAI_VOICES
            .iter()
            .find(|v| &v.id == voice)
            .ok_or("Unknown AssemblyAI voice")?;
        let language = if self.language.is_empty() {
            &selected.language
        } else {
            &self.language
        };
        Ok(Speech {
            url: format!("https://tts.{region}.assemblyai.com/v1/speech"),
            key: self.key.clone(),
            voice: voice.clone(),
            language: language.clone(),
            speed: req.rate.unwrap_or(0.5) * 2.,
        })
    }
}

impl CloudProvider for Backend {
    const NAME: &'static str = PROVIDER_ASSEMBLYAI;
    fn reads(&self) -> &ReadSlot {
        &self.reads
    }
    fn voices(&self) -> Result<Vec<TtsVoice>, TtsError> {
        Ok(ASSEMBLYAI_VOICES
            .iter()
            .map(|v| TtsVoice {
                id: v.id.clone(),
                name: v.name.clone(),
                language: v.locale.clone(),
            })
            .collect())
    }
    fn begin(
        &self,
        req: TtsRequest,
        token: CancelToken,
        read: Arc<CloudRead>,
    ) -> Result<(), TtsError> {
        self.prepare(&req)
            .map_err(TtsError::Backend)?
            .play(req, token, read)
    }
}

pub(super) struct Speech {
    url: String,
    key: String,
    voice: String,
    language: String,
    speed: f32,
}

impl PcmSpeech for Speech {
    const MAX_CHARS: usize = 1000;
    const THREAD: &'static str = "voicex-tts-assemblyai";
    async fn stream(
        &self,
        client: &reqwest::Client,
        text: &str,
        tx: &mpsc::Sender<Vec<u8>>,
        token: &CancelToken,
        captions: Option<(&CloudRead, usize)>,
    ) -> Result<bool, String> {
        let captions = captions.and_then(|(read, index)| Captions::begin(read, index, text));
        let mut body = json!({"model_id":MODEL,"voice_id":self.voice,"language":self.language,"text":text,
            "encoding":"pcm_s16le","sample_rate":PCM_RATE,"container":"raw"});
        let url = if captions.is_some() {
            body["word_boundaries"] = json!(true);
            format!("{}/events", self.url)
        } else {
            body["stream"] = json!(true);
            self.url.clone()
        };
        retry_cloud_stream(PROVIDER_ASSEMBLYAI, token, || async {
            let response = client
                .post(&url)
                .header("Authorization", &self.key)
                .json(&body)
                .timeout(Duration::from_secs(180))
                .send()
                .await
                .map_err(CloudStreamError::request)?;
            if !response.status().is_success() {
                let status = response.status();
                let message = match status.as_u16() {
                    402 => "AssemblyAI insufficient funds",
                    422 => "Check AssemblyAI voice, language and text",
                    _ => "AssemblyAI speech request failed",
                };
                return Err(CloudStreamError::http(status, message.into()));
            }
            stream_response(response, self.speed, tx, token, captions.as_ref()).await
        })
        .await
    }
}

pub(super) async fn render(
    s: &AppSettings,
    req: &TtsRequest,
    token: &CancelToken,
    sink: &mut PieceSink<'_>,
) -> Result<(), String> {
    Backend::new(s).prepare(req)?.render(req, token, sink).await
}

// The native endpoint accepts speed=1 only. Keep the pitch and the network
// chunk boundaries independent, and drain the last window before the next piece.
struct Tempo {
    engine: wsola::TimeStretch,
    converter: PcmConverter,
    input: Vec<f32>,
    output: Vec<f32>,
}

impl Tempo {
    fn new(speed: f32) -> Self {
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
    fn process(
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

async fn stream_response(
    mut response: reqwest::Response,
    speed: f32,
    tx: &mpsc::Sender<Vec<u8>>,
    token: &CancelToken,
    captions: Option<&Captions<'_>>,
) -> Result<bool, CloudStreamError> {
    let mut format = response
        .headers()
        .get("Content-Type")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("")
        .split(';')
        .map(str::trim);
    let content_type = format.next();
    let mut tempo = (speed != 1.).then(|| Tempo::new(speed));
    let mut total = 0;
    let mut output = |chunk: std::borrow::Cow<'_, [u8]>| match tempo.as_mut() {
        Some(t) => t.process(Some(&chunk), tx),
        None => Ok(tx.send(chunk.into_owned()).is_ok()),
    };
    if let Some(captions) = captions {
        if content_type != Some("text/event-stream") {
            return Err(CloudStreamError::response(
                "Expected AssemblyAI speech events".into(),
                false,
            ));
        }
        let mut events = SpeechEvents::new(response);
        let mut started = false;
        let mut flushed = false;
        let mut received_boundaries = false;
        while !token.is_cancelled() {
            let event = events.next(total > 0).await?;
            let fail = |msg: &str| CloudStreamError::response(msg.into(), total > 0);
            match event["type"].as_str() {
                Some("Begin") if !started => {
                    let config = &event["configuration"];
                    if config["sample_rate"] != PCM_RATE || config["encoding"] != "pcm_s16le" {
                        return Err(fail("Unexpected AssemblyAI PCM format"));
                    }
                    started = true;
                }
                Some("Audio") if started && !flushed => {
                    let data = event["audio"]
                        .as_str()
                        .ok_or_else(|| fail("Missing AssemblyAI PCM"))?;
                    let pcm = STANDARD
                        .decode(data)
                        .map_err(|_| fail("Invalid AssemblyAI PCM"))?;
                    total += pcm.len();
                    if !output(pcm.into())? {
                        return Ok(false);
                    }
                }
                Some("FlushDone") if started && !flushed => flushed = true,
                Some("WordBoundaries") if flushed => {
                    captions.finish(&event["words"], speed);
                    received_boundaries = true;
                }
                Some("Termination") if flushed => {
                    if !received_boundaries {
                        captions.finish(&Value::Null, speed);
                    }
                    break;
                }
                Some("Error") => return Err(fail("AssemblyAI speech synthesis failed")),
                _ => return Err(fail("Unexpected AssemblyAI speech event")),
            }
        }
        if token.is_cancelled() {
            return Ok(false);
        }
    } else {
        if content_type != Some("audio/pcm")
            || !format.clone().any(|s| s == "rate=24000")
            || !format.any(|s| s == "channels=1")
        {
            return Err(CloudStreamError::response(
                "Unexpected AssemblyAI PCM format".into(),
                false,
            ));
        }
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| CloudStreamError::stream(e, total > 0))?
        {
            if token.is_cancelled() {
                return Ok(false);
            }
            total += chunk.len();
            if !output(chunk.as_ref().into())? {
                return Ok(false);
            }
        }
    }
    if total == 0 || total % 2 != 0 {
        return Err(CloudStreamError::response(
            "Empty or incomplete AssemblyAI PCM".into(),
            total > 0,
        ));
    }
    if let Some(mut t) = tempo {
        return t.process(None, tx);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_selects_language_unless_overridden() {
        let mut settings = AppSettings {
            assemblyai_api_key: "fixture".into(),
            tts_provider_type: "assemblyai".into(),
            assemblyai_tts_voice: "aai-selena".into(),
            assemblyai_tts_rate: 0.75,
            assemblyai_tts_volume: 0.4,
            ..Default::default()
        };
        let req = crate::tts::voice::voice_request(&settings, "你好".into());
        assert_eq!(req.volume, Some(0.4));
        let first = Backend::new(&settings).prepare(&req).unwrap();
        assert_eq!(first.language, "english");
        assert_eq!(first.speed, 1.5);
        settings.assemblyai_tts_language = "chinese".into();
        let second = Backend::new(&settings).prepare(&req).unwrap();
        assert_eq!(second.language, "chinese");
        assert_eq!(second.voice, first.voice);
    }

    #[tokio::test]
    async fn speech_events_require_complete_audio_but_timings_are_optional() {
        let audio = concat!(
            "data: {\"type\":\"Begin\",\"configuration\":{\"sample_rate\":24000,\"encoding\":\"pcm_s16le\"}}\n\n",
            "data: {\"type\":\"Audio\",\"audio\":\"AQI=\"}\n\n",
            "data: {\"type\":\"FlushDone\"}\n\n"
        );
        let words = "data: {\"type\":\"WordBoundaries\",\"words\":[{\"word\":\"好。\",\"start\":0},{\"word\":\"再见！\",\"start\":500}]}\n\n";
        let end = "data: {\"type\":\"Termination\"}\n\n";
        for (suffix, expected) in [
            (format!("{words}{end}"), "再见！"),
            (end.into(), "好。再见！"),
            (String::new(), ""),
        ] {
            let read = CloudRead::default();
            let captions = Captions::begin(&read, 0, "好。再见！").unwrap();
            let chunks = format!("{audio}{suffix}")
                .as_bytes()
                .chunks(13)
                .map(|c| Ok::<_, std::io::Error>(c.to_vec()))
                .collect::<Vec<_>>();
            let response = http::Response::builder()
                .header("content-type", "text/event-stream; charset=utf-8")
                .body(reqwest::Body::wrap_stream(futures_util::stream::iter(
                    chunks,
                )))
                .unwrap();
            let (tx, rx) = mpsc::channel();
            let result = stream_response(
                response.into(),
                1.,
                &tx,
                &crate::tts::SessionSlot::default().claim(),
                Some(&captions),
            )
            .await;
            assert_eq!(rx.try_recv().unwrap(), [1, 2]);
            if suffix.is_empty() {
                assert!(result.unwrap_err().audio_emitted);
            } else {
                assert!(result.unwrap());
                assert_eq!(
                    read.timeline(PCM_RATE)
                        .lock()
                        .unwrap()
                        .at(0, 12000)
                        .unwrap()
                        .text,
                    expected
                );
            }
        }
    }

    #[test]
    fn tempo_reassembles_odd_chunks_and_drains_the_last_window() {
        let input: Vec<_> = (0..PCM_RATE / 2)
            .flat_map(|i| ((i as i16 % 120) * 100).to_le_bytes())
            .collect();
        let (tx, rx) = mpsc::channel();
        let mut tempo = Tempo::new(1.5);
        for part in input.chunks(991) {
            assert!(tempo.process(Some(part), &tx).unwrap());
        }
        let streamed = rx.try_iter().map(|v| v.len()).sum::<usize>();
        assert!(streamed > 0);
        assert!(tempo.process(None, &tx).unwrap());
        let tail = rx.try_iter().map(|v| v.len()).sum::<usize>();
        assert!(tail > 0);
        assert!((streamed + tail).abs_diff(input.len() * 2 / 3) < input.len() / 10);
    }
}
