//! Gemini 3.8 TTS via the v1beta Interactions API.
//! https://aistudio.google.com/docs/speech-generation#streaming
use std::sync::{Arc, mpsc};
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use voicex_core::settings::GEMINI_TTS;

use super::cloud_backend::{CloudProvider, CloudRead, ReadSlot};
use super::cloud_playback::PCM_RATE;
use super::pcm_speech::{PcmSpeech, SpeechEvents};
use super::piece::{PieceSink, require_api_key};
use super::{
    AppSettings, CancelToken, CloudStreamError, TtsError, TtsRequest, TtsVoice, retry_cloud_stream,
    voice::PROVIDER_GEMINI,
};

const ENDPOINT: &str = "https://generativelanguage.googleapis.com/v1beta/interactions";
// Keep long narration in short turns even when captions are off.
const MAX_CHARS: usize = 500;

#[derive(Clone)]
pub(super) struct Config {
    key: String,
    model: String,
    style: String,
}

pub(super) fn check_model(model: &str) -> Result<(), String> {
    if GEMINI_TTS.models.iter().any(|entry| entry.id == model) {
        Ok(())
    } else {
        Err(format!("Unknown Gemini TTS model: {model}"))
    }
}

impl Config {
    pub(super) fn new(s: &AppSettings) -> Self {
        Self {
            key: s.speech_key("tts:gemini").trim().into(),
            model: s.gemini_tts_model.clone(),
            style: s.gemini_tts_instruction.trim().into(),
        }
    }

    fn prepare(&self, request: &TtsRequest) -> Result<String, String> {
        require_api_key(&self.key)?;
        check_model(&self.model)?;
        Ok(request
            .voice
            .clone()
            .unwrap_or_else(|| GEMINI_TTS.voices[0].clone()))
    }

    fn body(&self, voice: &str, text: &str) -> Value {
        let mut content = json!({"type": "text", "text": text});
        if !self.style.is_empty() {
            content["annotations"] = json!([{"type": "speech_metadata", "style": self.style}]);
        }
        json!({
            "model": self.model,
            "store": false,
            "stream": true,
            "input": [{"type": "user_input", "content": [content]}],
            "response_format": {"type": "audio", "mime_type": "audio/l16", "sample_rate": PCM_RATE},
            "generation_config": {"speech_config": [{"voice": voice}]}
        })
    }

    pub(super) async fn stream_piece(
        &self,
        client: &reqwest::Client,
        voice: &str,
        text: &str,
        tx: &mpsc::Sender<Vec<u8>>,
        token: &CancelToken,
    ) -> Result<bool, String> {
        let body = self.body(voice, text);
        retry_cloud_stream(PROVIDER_GEMINI, token, || async {
            let response = client
                .post(ENDPOINT)
                .header("x-goog-api-key", &self.key)
                .json(&body)
                .timeout(Duration::from_secs(180))
                .send()
                .await
                .map_err(CloudStreamError::request)?;
            let status = response.status();
            if !status.is_success() {
                // The provider message can echo the input. Only log the status code.
                let detail = response
                    .json::<Value>()
                    .await
                    .ok()
                    .and_then(|v| v["error"]["status"].as_str().map(str::to_owned))
                    .unwrap_or_else(|| "Gemini TTS request failed".into());
                return Err(CloudStreamError::http(status, detail));
            }
            stream_response(response, tx, token).await
        })
        .await
    }
}

pub(super) struct Backend {
    config: Config,
    reads: ReadSlot,
}

impl Backend {
    pub(super) fn new(s: &AppSettings) -> Self {
        Self {
            config: Config::new(s),
            reads: ReadSlot::default(),
        }
    }
}

impl CloudProvider for Backend {
    const NAME: &'static str = PROVIDER_GEMINI;

    fn reads(&self) -> &ReadSlot {
        &self.reads
    }

    fn voices(&self) -> Result<Vec<TtsVoice>, TtsError> {
        Ok(GEMINI_TTS
            .voices
            .iter()
            .map(|name| TtsVoice {
                secondary: Vec::new(),
                id: name.clone(),
                name: name.clone(),
                language: "mul".into(),
            })
            .collect())
    }

    fn begin(
        &self,
        request: TtsRequest,
        token: CancelToken,
        read: Arc<CloudRead>,
    ) -> Result<(), TtsError> {
        let config = self.config.clone();
        let voice = config.prepare(&request).map_err(TtsError::Backend)?;
        Prepared(config, voice).play(request, token, read)
    }
}

struct Prepared(Config, String);
impl PcmSpeech for Prepared {
    const RATE_AT_PLAYBACK: bool = true;
    const MAX_CHARS: usize = MAX_CHARS;
    const THREAD: &'static str = "voicex-tts-gemini";
    async fn stream(
        &mut self,
        client: &reqwest::Client,
        text: &str,
        tx: &mpsc::Sender<Vec<u8>>,
        token: &CancelToken,
        _captions: Option<(&CloudRead, usize)>,
    ) -> Result<bool, String> {
        self.0.stream_piece(client, &self.1, text, tx, token).await
    }
}

pub(super) async fn render(
    settings: &AppSettings,
    request: &TtsRequest,
    token: &CancelToken,
    sink: &mut PieceSink<'_>,
) -> Result<(), String> {
    let config = Config::new(settings);
    let voice = config.prepare(request)?;
    Prepared(config, voice).render(request, token, sink).await
}

async fn stream_response(
    response: reqwest::Response,
    tx: &mpsc::Sender<Vec<u8>>,
    token: &CancelToken,
) -> Result<bool, CloudStreamError> {
    let mut events = SpeechEvents::new(response);
    let mut sent = 0;
    while !token.is_cancelled() {
        let event = events.next(sent > 0).await?;
        let fail = |msg: String| CloudStreamError::response(msg, sent > 0);
        match event["event_type"].as_str() {
            Some("step.delta") if event["delta"]["type"] == "audio" => {
                let audio = decode_audio(&event["delta"]).map_err(fail)?;
                sent += audio.len();
                if tx.send(audio).is_err() {
                    return Ok(false);
                }
            }
            Some("interaction.completed") if event["interaction"]["status"] == "completed" => {
                if sent == 0 {
                    return Err(fail("Gemini TTS returned no audio".into()));
                }
                if sent % 2 != 0 {
                    return Err(fail("Incomplete Gemini TTS PCM sample".into()));
                }
                return Ok(true);
            }
            Some("interaction.completed" | "interaction.failed" | "error") => {
                return Err(fail(format!(
                    "Gemini TTS failed: {}",
                    event["error"]["code"]
                        .as_str()
                        .or_else(|| event["interaction"]["status"].as_str())
                        .unwrap_or("stream error")
                )));
            }
            _ => {}
        }
    }
    Ok(false)
}

fn decode_audio(delta: &Value) -> Result<Vec<u8>, String> {
    if delta["mime_type"] != "audio/l16"
        || delta["channels"] != 1
        || delta["sample_rate"] != PCM_RATE
    {
        return Err("Unexpected Gemini TTS audio format".into());
    }
    STANDARD
        .decode(delta["data"].as_str().ok_or("Missing Gemini TTS audio")?)
        .map_err(|e| format!("Invalid Gemini TTS audio: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tts::SessionSlot;

    #[test]
    fn sends_style_separately_from_the_transcript() {
        let mut config = Config::new(&AppSettings::default());
        let text = "有 10.05 千牛。";
        let body = config.body("Kore", text);
        assert_eq!(body["store"], false);
        assert!(body["input"][0]["content"][0].get("annotations").is_none());
        config.style = "自然，慢一点".into();
        let body = config.body("Puck", text);
        let part = &body["input"][0]["content"][0];
        assert_eq!(part["text"], text);
        assert_eq!(part["annotations"][0]["style"], config.style);
        assert_eq!(
            body["generation_config"]["speech_config"][0]["voice"],
            "Puck"
        );
    }

    const AUDIO: &str = "data: {\"event_type\":\"step.delta\",\"delta\":{\"type\":\"audio\",\"mime_type\":\"audio/l16\",\"sample_rate\":24000,\"channels\":1,\"data\":\"AQI=\"}}\r\n\r\n";
    const END: &str = "data: {\"event_type\":\"interaction.completed\",\"interaction\":{\"status\":\"completed\"}}\n\n";

    async fn stream(input: String) -> (Result<bool, CloudStreamError>, Vec<u8>) {
        let parts = input
            .as_bytes()
            .chunks(19)
            .map(|c| Ok::<_, std::io::Error>(c.to_vec()))
            .collect::<Vec<_>>();
        let body = reqwest::Body::wrap_stream(futures_util::stream::iter(parts));
        let (tx, rx) = mpsc::channel();
        let result = stream_response(
            http::Response::new(body).into(),
            &tx,
            &SessionSlot::default().claim(),
        )
        .await;
        (result, rx.try_iter().flatten().collect())
    }

    #[tokio::test]
    async fn accepts_fragmented_pcm_only_with_a_successful_finish() {
        let (result, audio) = stream(format!("{AUDIO}{AUDIO}{END}data: [DONE]\n")).await;
        assert!(result.unwrap());
        assert_eq!(audio, [1, 2, 1, 2]);
        for input in [
            END.into(),
            AUDIO.into(),
            format!("{AUDIO}data: {{\"event_type\":\"error\"}}\n{END}"),
            format!("{AUDIO}{END}").replace("24000", "8000"),
            format!("{AUDIO}{END}").replace("AQI=", "AQ=="),
        ] {
            assert!(stream(input).await.0.is_err());
        }
    }
}
