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
use voicex_core::settings::{DeepgramTtsModel, SpeechVoice};
mod flux;

fn voice(model: DeepgramTtsModel, id: &str) -> Result<&'static SpeechVoice, String> {
    model
        .voices()
        .iter()
        .find(|v| v.id == id)
        .ok_or_else(|| format!("Unknown Deepgram {} voice", model.id()))
}

pub fn preview(s: &AppSettings) -> Result<&'static str, String> {
    let selected = voice(s.deepgram_tts_model, super::voice::provider_voice(s))?;
    if selected.locale == "zh-TW" {
        return Ok("你好，這是一段語音合成測試。");
    }
    Ok(super::voice::preview_sample(&selected.language))
}

// The CLI also accepts a complete voice ID as --tts-model for existing scripts.
pub(super) fn select_model<'a>(
    s: &mut AppSettings,
    model: Option<&'a str>,
    requested: Option<&'a str>,
) -> Result<Option<&'a str>, String> {
    let mut speaker = requested;
    let family = |id: &str| {
        DeepgramTtsModel::ALL
            .into_iter()
            .find(|m| m.voices().iter().any(|v| v.id == id))
            .ok_or_else(|| "Unknown Deepgram voice or model".to_owned())
    };
    if let Some(id) = model {
        if let Some(m) = DeepgramTtsModel::ALL.into_iter().find(|m| m.id() == id) {
            s.deepgram_tts_model = m;
        } else {
            s.deepgram_tts_model = family(id)?;
            speaker = requested.or(Some(id));
        }
    } else if let Some(id) = requested {
        s.deepgram_tts_model = family(id)?;
    }
    if let Some(id) = requested {
        voice(s.deepgram_tts_model, id)?;
    }
    Ok(speaker)
}

pub(super) struct Backend {
    reads: ReadSlot,
    family: DeepgramTtsModel,
    key: String,
}

impl Backend {
    pub(super) fn new(s: &AppSettings) -> Self {
        Self {
            reads: ReadSlot::default(),
            family: s.deepgram_tts_model,
            key: s.speech_key("tts:deepgram").trim().into(),
        }
    }
    pub(super) fn prepare(&self, req: &TtsRequest) -> Result<Speech, String> {
        require_api_key(&self.key)?;
        let selected = match &req.voice {
            Some(id) => voice(self.family, id)?,
            None => &self.family.voices()[0],
        };
        let speed = req.rate.unwrap_or(0.5) * 2.;
        Ok(Speech {
            key: self.key.clone(),
            model: &selected.id,
            speed,
            flux: (self.family == DeepgramTtsModel::Flux)
                .then(|| flux::Session::new(selected, speed)),
        })
    }
}

impl CloudProvider for Backend {
    const NAME: &'static str = PROVIDER_DEEPGRAM;
    fn reads(&self) -> &ReadSlot {
        &self.reads
    }
    fn voices(&self) -> Result<Vec<TtsVoice>, TtsError> {
        Ok(self
            .family
            .voices()
            .iter()
            .map(|v| TtsVoice {
                secondary: Vec::new(),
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
    flux: Option<flux::Session>,
}

impl PcmSpeech for Speech {
    const MAX_CHARS: usize = 2000;
    const THREAD: &'static str = "voicex-tts-deepgram";
    fn max_chars(&self) -> usize {
        if self.flux.is_some() {
            // Keep long turns within the streaming timeout even without captions.
            400
        } else {
            Self::MAX_CHARS
        }
    }
    async fn finish(&mut self) {
        if let Some(session) = &mut self.flux {
            session.close().await;
        }
    }
    async fn stream(
        &mut self,
        client: &reqwest::Client,
        text: &str,
        tx: &mpsc::Sender<Vec<u8>>,
        token: &CancelToken,
        _captions: Option<(&CloudRead, usize)>,
    ) -> Result<bool, String> {
        if let Some(session) = &mut self.flux {
            return session.stream(&self.key, text, tx, token).await;
        }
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
    fn flux_export_selects_the_voice_family_and_rejects_a_mismatch() {
        let s = AppSettings {
            tts_provider_type: PROVIDER_DEEPGRAM.into(),
            ..Default::default()
        };
        let export = |model: Option<&str>, voice: Option<&str>| {
            build_render_request(
                &s,
                &RenderOptions {
                    tts_model: model.map(str::to_owned),
                    voice: voice.map(str::to_owned),
                    ..Default::default()
                },
                "你好".into(),
            )
        };
        let (_, req) = export(Some("flux-manlok-zh"), None).unwrap();
        assert_eq!(req.voice.as_deref(), Some("flux-manlok-zh"));
        let (_, req) = export(Some("flux"), None).unwrap();
        assert_eq!(req.voice.as_deref(), Some("flux-haoran-zh"));
        let (selected, req) = export(None, Some("flux-manlok-zh")).unwrap();
        assert_eq!(selected.deepgram_tts_model, DeepgramTtsModel::Flux);
        assert_eq!(req.voice.as_deref(), Some("flux-manlok-zh"));
        assert!(preview(&selected).unwrap().contains("聽日"));
        assert!(export(Some("aura-2"), Some("flux-haoran-zh")).is_err());
        assert!(export(Some("flux"), Some("unknown")).is_err());
        assert_eq!(s.deepgram_tts_model, DeepgramTtsModel::Aura2);
    }

    #[test]
    fn preview_matches_each_voice_language() {
        use crate::tts::voice::preview_sample;
        for voice in DeepgramTtsModel::ALL
            .into_iter()
            .flat_map(DeepgramTtsModel::voices)
        {
            assert_eq!(
                preview_sample(&voice.language) == preview_sample("en"),
                voice.language == "en",
                "{}",
                voice.id
            );
        }
    }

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
