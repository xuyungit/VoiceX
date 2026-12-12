//! Shared with the settings UI: known incompatibilities must fail explicitly.
use super::{AsrConfig, AsrProviderType};
use serde::Deserialize;
use std::{collections::HashMap, sync::OnceLock};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Catalog {
    defaults: HashMap<String, String>,
    models: Vec<Model>,
    retired: Vec<RetiredModel>,
    replaced_models: Vec<DefaultMigration>,
    default_migrations: Vec<DefaultMigration>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RetiredModel {
    provider: String,
    id: String,
    shutdown_date: String,
    replacement: String,
    #[serde(default)]
    settings_fields: Vec<String>,
}
#[derive(Deserialize)]
struct DefaultMigration {
    field: String,
    previous: String,
    replacement: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Model {
    provider: String,
    id: String,
    modes: Vec<String>,
    #[serde(default)]
    delay: bool,
    #[serde(default)]
    max_recording_minutes: Option<u32>,
    max_hotwords: Option<usize>,
    gemini_transcription: Option<GeminiTranscription>,
    qwen_audio: Option<QwenAudioProtocol>,
    #[serde(default)]
    tencent_sentence_mode: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct GeminiTranscription {
    pub max_hotwords: usize,
}

impl Model {
    fn matches_id(&self, id: &str) -> bool {
        let id = id.trim();
        id == self.id
            || id.strip_prefix(&self.id)
                .is_some_and(|suffix| suffix.starts_with('-'))
    }
}

fn catalog() -> &'static Catalog {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("../../../src/shared/asrModels.json"))
            .expect("bundled ASR model catalog must be valid")
    })
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum QwenAudioProtocol {
    Message,
    Streaming,
    Batch,
}

// Message accepts only the model ID and dash-delimited snapshots. Other
// deployments historically use prefix matching, including custom suffixes.
pub(super) fn qwen_audio_protocol(id: &str) -> Option<QwenAudioProtocol> {
    let id = id.trim();
    catalog().models.iter().find_map(|model| {
        let protocol = model.qwen_audio?;
        if !id.starts_with(&model.id) {
            return None;
        }
        let matches = match protocol {
            QwenAudioProtocol::Message => model.matches_id(id),
            QwenAudioProtocol::Streaming => true,
            QwenAudioProtocol::Batch => !["streaming", "filetrans", "message"]
                .iter()
                .any(|kind| id.contains(kind)),
        };
        matches.then_some(protocol)
    })
}

pub fn default_model(key: &str) -> String {
    catalog()
        .defaults
        .get(key)
        .expect("ASR default must exist in catalog")
        .clone()
}

/// Migrate only exact IDs in their designated built-in settings fields. The
/// catalog intentionally omits migrations that would require a provider switch.
pub fn migrate_known_model_settings(value: &mut serde_json::Value) -> bool {
    let Some(object) = value.as_object_mut() else {
        return false;
    };
    let mut changed = false;
    let mut replace = |field: &str, previous: &str, replacement: &str| {
        if object.get(field).and_then(serde_json::Value::as_str) == Some(previous) {
            object.insert(field.to_string(), replacement.into());
            changed = true;
        }
    };
    for model in &catalog().retired {
        for field in &model.settings_fields {
            replace(field, &model.id, &model.replacement);
        }
    }
    for model in &catalog().replaced_models {
        replace(&model.field, &model.previous, &model.replacement);
    }
    if object
        .get("asrProviderType")
        .and_then(serde_json::Value::as_str)
        == Some("gemini-live")
    {
        object.insert("asrProviderType".into(), "gemini".into());
        object.insert("geminiRecognitionMode".into(), "realtime".into());
        changed = true;
    }
    changed
}

pub fn migrate_default_model_settings(value: &mut serde_json::Value) -> bool {
    let Some(object) = value.as_object_mut() else {
        return false;
    };
    let mut changed = false;
    for migration in &catalog().default_migrations {
        if object
            .get(&migration.field)
            .and_then(serde_json::Value::as_str)
            == Some(&migration.previous)
        {
            object.insert(
                migration.field.clone(),
                migration.replacement.clone().into(),
            );
            changed = true;
        }
    }
    changed
}

fn provider_model(provider: &str, id: &str) -> Option<&'static Model> {
    catalog()
        .models
        .iter()
        .filter(|model| model.provider == provider && model.matches_id(id))
        .max_by_key(|model| model.id.len())
}

pub fn supports_delay(provider: &str, id: &str) -> bool {
    provider_model(provider, id).is_some_and(|model| model.delay)
}

pub fn max_recording_minutes(provider: &str, id: &str) -> Option<u32> {
    provider_model(provider, id).and_then(|model| model.max_recording_minutes)
}

pub(super) fn gemini_transcription(provider: &str, id: &str) -> Option<&'static GeminiTranscription> {
    provider_model(provider, id)?.gemini_transcription.as_ref()
}

fn tencent_model(id: &str) -> Option<&'static Model> {
    catalog()
        .models
        .iter()
        .find(|model| model.provider == "tencent" && model.id == id)
}

pub(crate) fn tencent_sentence_mode(id: &str) -> Option<bool> {
    tencent_model(id)
        .map(|model| model.tencent_sentence_mode)
}

pub(crate) fn tencent_max_hotwords(id: &str) -> Option<usize> {
    tencent_model(id).and_then(|model| model.max_hotwords)
}

/// A local catalogue error has a safe, actionable explanation and full diagnostics.
#[derive(Debug)]
pub(crate) struct ModelSelectionError {
    pub technical_message: String,
    pub display_message: String,
}

pub fn validate_model(provider: &str, id: &str, mode: &str) -> Result<(), String> {
    validate_model_details(provider, id, mode).map_err(|error| error.technical_message)
}

fn validate_model_details(provider: &str, id: &str, mode: &str) -> Result<(), ModelSelectionError> {
    if id.trim().is_empty() {
        return Err(ModelSelectionError {
            technical_message: format!("{provider}: 请选择识别模型 / Select a model (mode={mode})"),
            display_message: "请选择识别模型。".into(),
        });
    }
    if let Some(model) = catalog().retired.iter().find(|model| {
        (model.provider == provider
            || (provider.starts_with("gemini") && model.provider.starts_with("gemini")))
            && model.id == id.trim()
    }) {
        return Err(ModelSelectionError {
            technical_message: format!(
                "{provider}: 模型 {} 已于 {} 停止服务。请选择 {} 或其他可用模型；原配置已保留。 / Model {} was shut down on {}. Select {} or another available model; your saved value is preserved. (mode={mode})",
                model.id, model.shutdown_date, model.replacement,
                model.id, model.shutdown_date, model.replacement
            ),
            display_message: format!("模型 {} 已停止服务，请改用 {} 或其他可用模型。", model.id, model.replacement),
        });
    }
    if let Some(model) = catalog()
        .models
        .iter()
        .filter(|m| {
            (m.provider == provider
                || (provider.starts_with("gemini") && m.provider.starts_with("gemini")))
                && m.matches_id(id)
        })
        .max_by_key(|m| m.id.len())
    {
        if model.provider != provider || !model.modes.iter().any(|m| m == mode) {
            return Err(ModelSelectionError {
                technical_message: format!("{provider}: 模型 {id} 不支持当前 {mode} 模式 / Model is not supported in this mode"),
                display_message: format!("模型 {id} 不支持当前 {mode} 模式，请切换模型或识别模式。"),
            });
        }
    }
    // Unknown IDs remain available for custom endpoints and future snapshots.
    Ok(())
}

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
            Soniox => validate_model_details("soniox", &self.soniox_model, "realtime"),
            Tencent => tencent_sentence_mode(&self.tencent_asr_model).map(|_| ()).ok_or_else(|| {
                ModelSelectionError {
                    technical_message: "Unsupported Tencent Cloud realtime ASR model".into(),
                    display_message: "请在下拉列表中选择腾讯云实时识别模型。".into(),
                }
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
    fn known_model_settings_migrate_exact_ids_to_supported_same_provider_models_once() {
        let modes = [
            ("qwenAsrModel", "realtime"),
            ("qwenAsrBatchModel", "batch"),
            ("funasrModel", "realtime"),
        ];
        for model in &catalog().retired {
            for field in &model.settings_fields {
                let mode = modes.iter().find(|(key, _)| *key == field).unwrap().1;
                assert!(validate_model(&model.provider, &model.id, mode).is_err());
                assert!(validate_model(&model.provider, &model.replacement, mode).is_ok());
                let mut raw = serde_json::json!({
                    "asrProviderType": model.provider,
                    "qwenAsrRecognitionMode": "realtime_refine",
                    "qwenAsrWsUrl": "wss://custom.example/realtime",
                    "llmCustomEndpoints": [{"model": model.id}]
                });
                raw[field] = model.id.clone().into();
                let mut expected = raw.clone();
                expected[field] = model.replacement.clone().into();
                assert!(migrate_known_model_settings(&mut raw));
                assert_eq!(raw, expected);
                assert!(!migrate_known_model_settings(&mut raw));
            }
        }
    }

    #[test]
    fn gemini_live_default_migration_preserves_custom_models_and_other_fields() {
        let mut raw = serde_json::json!({"geminiLiveModel":"gemini-3.1-flash-live-preview", "geminiModel":"gemini-3.1-flash-live-preview"});
        assert!(migrate_default_model_settings(&mut raw));
        assert_eq!(raw["geminiLiveModel"], "gemini-3.8-live");
        assert_eq!(raw["geminiModel"], "gemini-3.1-flash-live-preview");
        assert!(!migrate_default_model_settings(&mut raw));
        for id in [
            "my-deployment",
            "gemini-3.1-flash-live-preview-custom",
            "",
            "  ",
        ] {
            let mut raw = serde_json::json!({"geminiLiveModel":id,"qwenAsrModel":id,"qwenAsrBatchModel":id,"funasrModel":id});
            let original = raw.clone();
            assert!(!migrate_known_model_settings(&mut raw));
            assert!(!migrate_default_model_settings(&mut raw));
            assert_eq!(raw, original);
        }
    }

    #[test]
    fn replaced_gemini_live_model_migrates_even_after_prior_default_migration() {
        let mut raw = serde_json::json!({"modelDefaultsVersion":1,"geminiLiveModel":"gemini-3.1-flash-live-preview","geminiModel":"gemini-3.1-flash-live-preview"});
        assert!(migrate_known_model_settings(&mut raw));
        assert_eq!(raw["geminiLiveModel"], "gemini-3.8-live");
        assert_eq!(raw["geminiModel"], "gemini-3.1-flash-live-preview");
        assert!(!migrate_known_model_settings(&mut raw));
    }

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
        let restored: crate::commands::settings::AppSettings =
            serde_json::from_value(batch).unwrap();
        assert_eq!(restored.gemini_recognition_mode, "batch");
        assert_eq!(restored.gemini_model, "custom-batch");
    }

    #[test]
    fn asynchronous_filetrans_snapshot_is_blocked_without_a_cross_protocol_migration() {
        let id = "qwen3-asr-flash-filetrans-2025-11-17";
        let mut raw = serde_json::json!({"qwenAsrBatchModel":id});
        let original = raw.clone();
        assert!(!migrate_known_model_settings(&mut raw));
        assert_eq!(raw, original);
        let error = validate_model("qwen", id, "batch").unwrap_err();
        assert!(error.contains("2026-10-10"));
        assert!(error.contains("your saved value is preserved"));
        assert!(validate_model("custom", id, "batch").is_ok());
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
    fn retirement_does_not_claim_unknown_ids_or_other_providers() {
        assert!(validate_model("custom", "gemini-3.1-flash-lite-preview", "batch").is_ok());
        assert!(validate_model(
            "gemini",
            "gemini-3.1-flash-lite-preview-my-deployment",
            "batch"
        )
        .is_ok());
    }

    #[test]
    fn retired_ids_are_not_presets_or_defaults() {
        for retired in &catalog().retired {
            assert!(!catalog()
                .models
                .iter()
                .any(|model| model.provider == retired.provider && model.id == retired.id));
            assert!(!catalog().defaults.values().any(|id| id == &retired.id));
        }
    }
    #[test]
    fn modes_reject_known_mismatches_but_keep_custom_ids() {
        assert!(validate_model("openai", "gpt-live-transcribe", "batch").is_err());
        assert!(validate_model("openai", "gpt-transcribe", "realtime").is_ok());
        assert!(validate_model("qwen", "qwen-audio-3.0-asr-flash-filetrans", "batch").is_err());
        assert!(validate_model("soniox", "stt-async-v5", "realtime").is_err());
        assert!(validate_model("openai", "my-custom-deployment", "batch").is_ok());
        assert!(validate_model("gemini", "gemini-3.5-transcribe-live", "batch").is_err());
        assert!(validate_model("gemini", "gemini-transcribe-live-1", "batch").is_err());
        assert!(validate_model("gemini-live", "gemini-transcribe-1", "realtime").is_err());
        assert!(validate_model("gemini-live", "gemini-4-live", "realtime").is_ok());
        assert!(validate_model("gemini", "gemini-4-live", "batch").is_err());
        assert!(validate_model("gemini-live", "gemini-4-live-translate", "realtime").is_err());
        assert!(
            validate_model("gemini-live", "gemini-3.1-flash-live-preview", "realtime").is_err()
        );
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
    #[test]
    fn catalog_ids_are_unique_per_provider() {
        let mut seen = std::collections::HashSet::new();
        for m in &catalog().models {
            assert!(seen.insert((&m.provider, &m.id)));
        }
    }
}
