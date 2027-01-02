//! Seed-TTS 3.0 single-input HTTP streaming protocol.
//! https://docs.volcengine.com/docs/doubao-voice/seed-tts-3-0-http-streaming?lang=zh

use base64::Engine;
use reqwest::{Client, RequestBuilder, Url};
use serde::Deserialize;
use serde_json::json;

use super::{Event, VolcengineConfig, first_line};

use crate::tts::seed_model::V3_ID as MODEL_ID;

pub(super) fn request(
    client: &Client,
    config: &VolcengineConfig,
    text: &str,
    speaker: &str,
    sample_rate: u32,
    speech_rate: i32,
    subtitles: bool,
) -> RequestBuilder {
    let mut url = Url::parse("https://voice.cn-beijing.volces.com/api/v3/text-to-speech").unwrap();
    url.path_segments_mut()
        .unwrap()
        .extend([speaker, "streaming"]);
    let mut voice_settings = json!({
        "speed": 1.0 + f64::from(speech_rate) / 100.0,
        "pitch": config.pitch,
    });
    let instruction = config.instruction.trim();
    if !instruction.is_empty() {
        voice_settings["instructions"] = json!([instruction]);
    }
    client.post(url).json(&json!({
        "text": text,
        "model_id": MODEL_ID,
        "language_code": config.language,
        "output_format": { "format": "mp3", "sample_rate": sample_rate },
        "voice_settings": voice_settings,
        // Read arbitrary selected text, which can contain Markdown link labels.
        "enable_inline_tag": false,
        "enable_subtitle": subtitles,
    }))
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "lowercase")]
enum WireEvent {
    Ready,
    Audio {
        audio: String,
    },
    Alignment {
        #[serde(default)]
        words: serde_json::Value,
    },
    Final {
        is_final: bool,
        reason: String,
    },
    Error {
        error: ProviderError,
    },
}

#[derive(Deserialize)]
struct ProviderError {
    code: String,
    message: String,
}

impl ProviderError {
    fn detail(self) -> String {
        format!("provider error {}: {}", self.code, self.message)
    }
}

pub(super) fn error_detail(body: &str) -> String {
    match serde_json::from_str(body) {
        Ok(WireEvent::Error { error }) => error.detail(),
        _ => first_line(body),
    }
}

pub(super) fn parse_event(line: &[u8]) -> Result<Event, String> {
    let event =
        serde_json::from_slice(line).map_err(|err| format!("malformed 3.0 event: {err}"))?;
    match event {
        WireEvent::Ready => Ok(Event::Metadata),
        WireEvent::Alignment { words } => Ok(Event::Alignment(words)),
        WireEvent::Audio { audio } if audio.is_empty() => Err("empty 3.0 audio event".into()),
        WireEvent::Audio { audio } => base64::engine::general_purpose::STANDARD
            .decode(audio)
            .map(Event::Audio)
            .map_err(|err| format!("bad base64 in 3.0 audio: {err}")),
        WireEvent::Final {
            is_final: true,
            reason,
        } if reason == "TTS_STREAM_FINAL_REASON_CLOSED" => Ok(Event::Finished),
        WireEvent::Final { reason, .. } => Err(format!("unexpected 3.0 final event: {reason}")),
        WireEvent::Error { error } => Err(error.detail()),
    }
}
