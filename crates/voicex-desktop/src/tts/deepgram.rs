//! https://developers.deepgram.com/reference/text-to-speech/speak-request
use super::{
    AppSettings, CancelToken, CloudStreamError, TtsError, TtsRequest, TtsVoice,
    cloud_backend::{CloudProvider, CloudRead, ReadSlot},
    cloud_playback::PCM_RATE,
    pcm_speech::{PcmSpeech, stream_raw_pcm},
    piece::{PieceSink, require_api_key},
    retry_cloud_stream,
    voice::PROVIDER_DEEPGRAM,
};
use std::{
    sync::{Arc, mpsc},
    time::Duration,
};
use voicex_core::settings::{DEEPGRAM_VOICES, SpeechVoice};

pub(super) fn voice(id: &str) -> Result<&'static SpeechVoice, String> {
    DEEPGRAM_VOICES
        .iter()
        .find(|v| v.id == id)
        .ok_or_else(|| "Unknown Deepgram Aura-2 voice".into())
}

pub fn preview(s: &AppSettings) -> Result<&'static str, String> {
    Ok(super::voice::preview_sample(
        &voice(&s.deepgram_tts_voice)?.language,
    ))
}

pub(super) struct Backend {
    reads: ReadSlot,
    key: String,
}

impl Backend {
    pub(super) fn new(s: &AppSettings) -> Self {
        Self {
            reads: ReadSlot::default(),
            key: s.speech_key("tts:deepgram").trim().into(),
        }
    }
    pub(super) fn prepare(&self, req: &TtsRequest) -> Result<Speech, String> {
        require_api_key(&self.key)?;
        Ok(Speech {
            key: self.key.clone(),
            model: &voice(req.voice.as_ref().unwrap_or(&DEEPGRAM_VOICES[0].id))?.id,
            speed: req.rate.unwrap_or(0.5) * 2.,
        })
    }
}

impl CloudProvider for Backend {
    const NAME: &'static str = PROVIDER_DEEPGRAM;
    fn reads(&self) -> &ReadSlot {
        &self.reads
    }
    fn voices(&self) -> Result<Vec<TtsVoice>, TtsError> {
        Ok(DEEPGRAM_VOICES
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
    key: String,
    model: &'static str,
    speed: f32,
}

impl PcmSpeech for Speech {
    const MAX_CHARS: usize = 2000;
    const THREAD: &'static str = "voicex-tts-deepgram";
    async fn stream(
        &mut self,
        client: &reqwest::Client,
        text: &str,
        tx: &mpsc::Sender<Vec<u8>>,
        token: &CancelToken,
        _captions: Option<(&CloudRead, usize)>,
    ) -> Result<bool, String> {
        retry_cloud_stream(PROVIDER_DEEPGRAM, token, || async {
            let response = client
                .post("https://api.deepgram.com/v1/speak")
                .query(&[
                    ("model", self.model),
                    ("encoding", "linear16"),
                    ("container", "none"),
                    ("sample_rate", &PCM_RATE.to_string()),
                    ("mip_opt_out", "true"),
                ])
                .header("Authorization", format!("Token {}", self.key))
                .json(&serde_json::json!({"text":text}))
                .timeout(Duration::from_secs(180))
                .send()
                .await
                .map_err(CloudStreamError::request)?;
            let status = response.status();
            if !status.is_success() {
                let message = match status.as_u16() {
                    401 | 403 => "Check Deepgram API key and permissions",
                    402 => "Deepgram insufficient funds",
                    413 => "Deepgram speech input too long",
                    _ => "Deepgram speech request failed",
                };
                return Err(CloudStreamError::http(status, message.into()));
            }
            stream_raw_pcm(response, "audio/l16", self.speed, tx, token).await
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tts::{
        render::{RenderOptions, build_render_request},
        voice::voice_request,
    };

    #[test]
    fn export_uses_the_reading_connection_and_keeps_voice_overrides_local() {
        let mut s = AppSettings {
            deepgram_api_key: "dictation".into(),
            tts_provider_type: PROVIDER_DEEPGRAM.into(),
            deepgram_tts_volume: 0.4,
            ..Default::default()
        };
        s.import_services();
        assert_eq!(Backend::new(&s).key, "dictation");
        let mut other = voicex_core::settings::services::Account::new("asr:deepgram");
        other.access.key = "reading".into();
        let id = other.id.clone();
        s.save_account(other).unwrap();
        s.bind("tts:deepgram", &id).unwrap();
        let options = RenderOptions {
            tts_model: Some("aura-2-ama-ja".into()),
            speed: Some(1.25),
            ..Default::default()
        };
        let (effective, req) = build_render_request(&s, &options, "こんにちは".into()).unwrap();
        let speech = Backend::new(&effective).prepare(&req).unwrap();
        assert_eq!(speech.key, "reading");
        assert_eq!(speech.model, "aura-2-ama-ja");
        assert!(preview(&effective).unwrap().contains("こんにちは"));
        assert_eq!(speech.speed, 1.25);
        assert_eq!(req.volume, Some(0.4));
        assert_eq!(s.deepgram_tts_voice, "aura-2-thalia-en");
        assert_eq!(s.deepgram_api_key, "dictation");
        s.bind("tts:deepgram", "").unwrap();
        assert!(
            Backend::new(&s)
                .prepare(&voice_request(&s, "test".into()))
                .is_err()
        );
    }
}
