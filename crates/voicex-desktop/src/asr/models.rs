//! Apply the shared catalog to the active capture pipeline.
use super::{AsrConfig, AsrProviderType};
pub use voicex_core::settings::asr::*;

impl AsrConfig {
    pub fn validate_model_selection(&self) -> Result<(), String> {
        self.validate_model_selection_details()
            .map_err(|error| error.technical_message)
    }

    pub(crate) fn validate_model_selection_details(&self) -> Result<(), ModelSelectionError> {
        use AsrProviderType::*;
        match self.provider_type {
            OpenAI => {
                validate_model_details("openai", &self.openai_asr_model, &self.openai_asr_mode)?;
                if self.post_recording_batch_refine_enabled() {
                    validate_model_details("openai", &self.openai_asr_refine_model, "batch")?;
                }
                Ok(())
            }
            Qwen => {
                let realtime = !self.is_batch();
                if realtime {
                    validate_model_details("qwen", &self.qwen_model, "realtime")?;
                }
                if !realtime || self.post_recording_batch_refine_enabled() {
                    validate_model_details("qwen", &self.qwen_batch_model, "batch")?;
                }
                Ok(())
            }
            Gemini => validate_model_details("gemini", &self.gemini_model, "batch"),
            GeminiLive => {
                validate_model_details("gemini-live", &self.gemini_live_model, "realtime")?;
                if self.post_recording_batch_refine_enabled() {
                    validate_model_details("gemini", &self.gemini_model, "batch")?;
                }
                Ok(())
            }
            FunAsr => validate_model_details("funasr", &self.funasr_model, "realtime"),
            AssemblyAi => super::assemblyai::validate(self).map_err(|msg| ModelSelectionError {
                technical_message: msg.clone(),
                display_message: msg,
            }),
            Deepgram => validate_model_details("deepgram", &self.deepgram_model, "realtime"),
            Soniox => validate_model_details("soniox", &self.soniox_model, "realtime"),
            Tencent => tencent_sentence_mode(&self.tencent_asr_model)
                .map(|_| ())
                .ok_or_else(|| ModelSelectionError {
                    technical_message: "Unsupported Tencent Cloud realtime ASR model".into(),
                    display_message: "请在下拉列表中选择腾讯云实时识别模型。".into(),
                }),
            Cohere => validate_model_details("cohere", &self.cohere_model, "batch"),
            StepAudio => validate_model_details("stepaudio", &self.stepaudio_model, "batch"),
            Mimo => validate_model_details("mimo", &self.mimo_model, "batch"),
            DeepSeek => Ok(()),
            ElevenLabs => {
                if !self.is_batch() {
                    validate_model_details(
                        "elevenlabs",
                        &self.elevenlabs_realtime_model,
                        "realtime",
                    )?;
                }
                if self.is_batch() || self.post_recording_batch_refine_enabled() {
                    validate_model_details("elevenlabs", &self.elevenlabs_batch_model, "batch")?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub fn openai_refinement_config(&self) -> Self {
        let mut config = self.clone();
        config.openai_asr_model = self.openai_asr_refine_model.clone();
        config
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gemini_provider_migration_preserves_existing_modes_and_models() {
        let mut live = serde_json::json!({"asrProviderType":"gemini-live", "geminiLiveModel":"custom-live", "geminiModel":"custom-batch", "geminiApiKey":"key"});
        assert!(migrate_known_model_settings(&mut live));
        assert_eq!(live["asrProviderType"], "gemini");
        assert_eq!(live["geminiRecognitionMode"], "realtime");
        assert_eq!(live["geminiLiveModel"], "custom-live");
        assert_eq!(live["geminiModel"], "custom-batch");
        assert_eq!(live["geminiApiKey"], "key");
        assert!(!migrate_known_model_settings(&mut live));
        let mut batch =
            serde_json::json!({"asrProviderType":"gemini", "geminiModel":"custom-batch"});
        assert!(!migrate_known_model_settings(&mut batch));
        let restored: crate::asr::AppSettings = serde_json::from_value(batch).unwrap();
        assert_eq!(restored.gemini_recognition_mode, "batch");
        assert_eq!(restored.gemini_model, "custom-batch");
    }

    #[test]
    fn retired_model_rejects_saved_config_without_replacing_it() {
        let mut config = AsrConfig::default();
        config.provider_type = AsrProviderType::Gemini;
        config.gemini_model = "gemini-3.1-flash-lite-preview".into();
        let error = config.validate_model_selection().unwrap_err();
        assert!(error.contains("2026-05-25"));
        assert!(error.contains("gemini-3.1-flash-lite"));
        assert!(error.contains("your saved value is preserved"));
        assert_eq!(config.gemini_model, "gemini-3.1-flash-lite-preview");
        assert!(validate_model("gemini", " gemini-3.1-flash-lite-preview ", "batch").is_err());
        assert!(validate_model("gemini-live", &config.gemini_model, "realtime").is_err());
    }

    #[tokio::test]
    async fn retired_model_fails_before_audio_access_or_client_creation() {
        let mut config = AsrConfig::default();
        config.provider_type = AsrProviderType::Gemini;
        config.gemini_model = "gemini-3.1-flash-lite-preview".into();
        let path = std::path::PathBuf::from("unused-retired-model-test.ogg");
        let error = crate::asr::transcribe_audio_path_detailed(
            &path,
            &mut config,
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap_err();
        assert!(error.contains("was shut down on 2026-05-25"));
        assert_eq!(config.gemini_model, "gemini-3.1-flash-lite-preview");
    }

    #[test]
    fn refinement_uses_its_own_model_without_mutating_live_config() {
        let mut config = AsrConfig::default();
        config.openai_asr_model = "gpt-live-transcribe".into();
        config.openai_asr_refine_model = "gpt-4o-transcribe".into();
        assert_eq!(
            config.openai_refinement_config().openai_asr_model,
            "gpt-4o-transcribe"
        );
        assert_eq!(config.openai_asr_model, "gpt-live-transcribe");
    }
}
