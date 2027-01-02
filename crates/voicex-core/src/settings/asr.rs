use serde::Deserialize;
use std::{collections::HashMap, sync::OnceLock};

// https://developers.deepgram.com/docs/models-languages-overview
// https://developers.deepgram.com/docs/nova-3-language-prompting
// https://docs.soniox.com/stt/concepts/supported-languages
// https://help.aliyun.com/zh/model-studio/qwen-audio-asr-streaming-client-events
// https://help.aliyun.com/zh/model-studio/qwen-asr-message-client-events
// https://help.aliyun.com/zh/model-studio/qwen-audio-asr-http-api
// https://help.aliyun.com/zh/model-studio/qwen-asr-realtime-client-events
// https://help.aliyun.com/zh/model-studio/qwen-asr-api-reference
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Languages {
    nova3: Vec<String>,
    nova2: Vec<String>,
    pub nova3_hints: Vec<String>,
    pub soniox: Vec<String>,
    pub qwen_partial: Vec<String>,
    #[serde(rename = "qwenOther")]
    qwen_audio: Vec<String>,
    #[serde(rename = "qwenBatchExtra")]
    qwen_batch: Vec<String>,
    pub qwen_legacy: Vec<String>,
}

pub static LANGUAGES: std::sync::LazyLock<Languages> = std::sync::LazyLock::new(|| {
    let mut languages: Languages =
        serde_json::from_str(include_str!("../../../../assets/config/asr/languages.json"))
            .expect("ASR language catalog");
    // The three lists are additive. Keep live-preview languages first in every picker.
    languages
        .qwen_audio
        .splice(..0, languages.qwen_partial.iter().cloned());
    languages
        .qwen_batch
        .splice(..0, languages.qwen_audio.iter().cloned());
    languages
});

impl Languages {
    pub fn qwen_audio(&self, model: &str) -> &[String] {
        if provider_model("qwen", model).is_some_and(|m| m.qwen_extended_languages) {
            &self.qwen_batch
        } else {
            &self.qwen_audio
        }
    }

    pub fn deepgram(&self, model: &str) -> &[String] {
        match model.trim() {
            "nova-3" => &self.nova3,
            "nova-2" => &self.nova2,
            _ => &[],
        }
    }
}

// VoiceX already capped realtime hints at four. The HTTP API enforces the same limit.
pub const QWEN_HINT_LIMIT: usize = 4;

// Accept earlier free-text settings. Qwen-Audio and Qwen3 spell Filipino differently.
pub fn qwen_language_codes(raw: &str) -> Vec<String> {
    let mut codes = Vec::new();
    for part in
        raw.split(|c: char| c.is_whitespace() || matches!(c, ',' | '，' | '、' | ';' | '；'))
    {
        let mut code = part.to_ascii_lowercase();
        match code.as_str() {
            "" | "auto" => continue,
            "fil" => code = "tl".into(),
            _ => {}
        }
        if !codes.contains(&code) {
            codes.push(code);
        }
    }
    codes
}

pub fn qwen_audio_hints(model: &str, raw: &str) -> Vec<String> {
    let supported = LANGUAGES.qwen_audio(model);
    // Both passes must start with the same selection, even for old free-text lists.
    qwen_language_codes(raw)
        .into_iter()
        .take(QWEN_HINT_LIMIT)
        .filter(|code| supported.contains(code))
        .collect()
}

// The older single-language API explicitly recommends detection for mixed speech.
pub fn qwen_single_language(raw: &str) -> Option<&'static str> {
    let codes = qwen_language_codes(raw);
    let [code] = codes.as_slice() else {
        return None;
    };
    let code = if code == "tl" { "fil" } else { code.as_str() };
    LANGUAGES
        .qwen_legacy
        .iter()
        .find(|s| *s == code)
        .map(String::as_str)
}

pub fn deepgram_uses_hints(model: &str, language: &str) -> bool {
    model.trim() == "nova-3" && language.trim().eq_ignore_ascii_case("multi")
}

// Soniox profiles already store a comma-separated list. Match codes without
// case sensitivity, but keep region tags such as zh-HK in their API spelling.
pub fn language_hints<'a>(raw: &'a str, supported: &'a [String]) -> Vec<&'a str> {
    let mut hints = Vec::new();
    for value in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let code = language_code(value, supported);
        if !hints.contains(&code) {
            hints.push(code);
        }
    }
    hints
}

pub fn language_code<'a>(value: &'a str, supported: &'a [String]) -> &'a str {
    supported
        .iter()
        .find(|s| s.eq_ignore_ascii_case(value.trim()))
        .map_or(value.trim(), String::as_str)
}

pub const DEEPGRAM_LANGUAGE: &str = "zh";
pub const VOLCENGINE_ASYNC: &str = "wss://openspeech.bytedance.com/api/v3/sauc/bigmodel_async";
pub const VOLCENGINE_NOSTREAM: &str =
    "wss://openspeech.bytedance.com/api/v3/sauc/bigmodel_nostream";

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
    label: Option<String>,
    modes: Vec<String>,
    note: Option<String>,
    status: Option<String>,
    // Keep the mode constraints for saved IDs even after removing a preset.
    #[serde(default)]
    hidden: bool,
    supports_context: Option<bool>,
    supports_hotword: Option<bool>,
    #[serde(default)]
    delay: bool,
    #[serde(default)]
    max_recording_minutes: Option<u32>,
    max_hotwords: Option<usize>,
    gemini_transcription: Option<GeminiTranscription>,
    qwen_audio: Option<QwenAudioProtocol>,
    #[serde(default)]
    supports_pickup_scene: bool,
    #[serde(default)]
    qwen_extended_languages: bool,
    #[serde(default)]
    tencent_sentence_mode: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeminiTranscription {
    pub max_hotwords: usize,
}

impl Model {
    fn matches_id(&self, id: &str) -> bool {
        let id = id.trim();
        id == self.id
            || id
                .strip_prefix(&self.id)
                .is_some_and(|suffix| suffix.starts_with('-'))
    }
}

fn catalog() -> &'static Catalog {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("../../../../assets/config/asr/models.json"))
            .expect("bundled ASR model catalog must be valid")
    })
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum QwenAudioProtocol {
    Message,
    Streaming,
    Streaming4,
    Batch,
    Batch4,
}

impl QwenAudioProtocol {
    pub fn is_batch(self) -> bool {
        matches!(self, Self::Batch | Self::Batch4)
    }
}

#[derive(Clone, Copy, Debug, Default, serde::Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum QwenPickupScene {
    #[default]
    Near,
    Far,
}

pub fn qwen_supports_pickup_scene(id: &str) -> bool {
    provider_model("qwen", id).is_some_and(|model| model.supports_pickup_scene)
}

pub fn qwen_native_polish(model: &str) -> bool {
    matches!(
        qwen_audio_protocol(model),
        Some(QwenAudioProtocol::Message | QwenAudioProtocol::Streaming4)
    )
}

// The Qwen-Audio 4 presets use inline hotwords. Precompiled lists are
// bound to a target model and cannot be carried over from 3.x.
pub fn qwen_precompiled_vocabulary(model: &str) -> bool {
    matches!(
        qwen_audio_protocol(model),
        Some(QwenAudioProtocol::Message | QwenAudioProtocol::Streaming | QwenAudioProtocol::Batch)
    )
}

// Message and v4 accept the model ID and dash-delimited snapshots. Other
// deployments historically use prefix matching, including custom suffixes.
pub fn qwen_audio_protocol(id: &str) -> Option<QwenAudioProtocol> {
    let id = id.trim();
    catalog().models.iter().find_map(|model| {
        let protocol = model.qwen_audio?;
        let matches = match protocol {
            QwenAudioProtocol::Streaming | QwenAudioProtocol::Batch => id.starts_with(&model.id),
            _ => model.matches_id(id),
        };
        if protocol.is_batch()
            && ["streaming", "filetrans", "message"]
                .iter()
                .any(|kind| id.contains(kind))
        {
            return None;
        }
        matches.then_some(protocol)
    })
}

/// Keep model labels stable across stored history records.
pub fn qwen_history_model(id: &str) -> String {
    format!("Qwen / {}", id.trim())
}

pub fn transcribe_history_model(id: &str) -> String {
    format!("Local / transcribe.cpp / {}", id.trim())
}

// Only repair labels emitted by known older recording paths.
pub(crate) fn legacy_asr_history_model(name: &str) -> Option<String> {
    if let Some(id) = name.strip_prefix("transcribe.cpp / ") {
        return Some(transcribe_history_model(id));
    }
    if name.contains(" / ") {
        return None;
    }
    if name == crate::local_asr::model_label() {
        return Some(crate::local_asr::default_history_model());
    }
    provider_model("qwen", name)
        .filter(|model| model.modes.iter().any(|mode| mode == "realtime"))
        .map(|_| qwen_history_model(name))
}

pub fn qwen_batch_history_model(realtime: Option<&str>, batch: &str) -> String {
    match realtime {
        Some(model) => format!(
            "{} + batch refine({})",
            qwen_history_model(model),
            batch.trim()
        ),
        None => qwen_history_model(batch),
    }
}

pub fn default_model(key: &str) -> String {
    catalog()
        .defaults
        .get(key)
        .expect("ASR default must exist in catalog")
        .clone()
}

pub fn choices(provider: &'static str, mode: &'static str) -> impl Iterator<Item = &'static str> {
    catalog()
        .models
        .iter()
        .filter(move |m| !m.hidden && m.provider == provider && m.modes.iter().any(|v| v == mode))
        .map(|m| m.id.as_str())
}

fn exact_model(provider: &str, id: &str) -> Option<&'static Model> {
    catalog()
        .models
        .iter()
        .find(|m| m.provider == provider && m.id == id)
}

pub fn model_label(provider: &str, id: &str) -> Option<&'static str> {
    exact_model(provider, id)?.label.as_deref()
}

pub fn option_details(provider: &str, id: &str) -> (Option<&'static str>, bool) {
    exact_model(provider, id)
        .map(|m| (m.note.as_deref(), m.status.as_deref() == Some("legacy")))
        .unwrap_or_default()
}

pub fn funasr_capabilities(id: &str) -> Option<(bool, bool)> {
    let model = provider_model("funasr", id)?;
    Some((model.supports_context?, model.supports_hotword?))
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

pub fn gemini_transcription(provider: &str, id: &str) -> Option<&'static GeminiTranscription> {
    provider_model(provider, id)?.gemini_transcription.as_ref()
}

fn tencent_model(id: &str) -> Option<&'static Model> {
    exact_model("tencent", id)
}

pub fn tencent_sentence_mode(id: &str) -> Option<bool> {
    tencent_model(id).map(|model| model.tencent_sentence_mode)
}

pub fn assemblyai_max_hotwords(id: &str) -> Option<usize> {
    exact_model("assemblyai", id)?.max_hotwords
}

pub const DICTATION: &str = "dictation";

pub fn tencent_max_hotwords(id: &str) -> Option<usize> {
    tencent_model(id).and_then(|model| model.max_hotwords)
}

/// A local catalogue error has a safe, actionable explanation and full diagnostics.
#[derive(Debug)]
pub struct ModelSelectionError {
    pub technical_message: String,
    pub display_message: String,
}

pub fn validate_model(provider: &str, id: &str, mode: &str) -> Result<(), String> {
    validate_model_details(provider, id, mode).map_err(|error| error.technical_message)
}

pub fn validate_model_details(
    provider: &str,
    id: &str,
    mode: &str,
) -> Result<(), ModelSelectionError> {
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
                model.id,
                model.shutdown_date,
                model.replacement,
                model.id,
                model.shutdown_date,
                model.replacement
            ),
            display_message: format!(
                "模型 {} 已停止服务，请改用 {} 或其他可用模型。",
                model.id, model.replacement
            ),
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
                technical_message: format!(
                    "{provider}: 模型 {id} 不支持当前 {mode} 模式 / Model is not supported in this mode"
                ),
                display_message: format!(
                    "模型 {id} 不支持当前 {mode} 模式，请切换模型或识别模式。"
                ),
            });
        }
    }
    // Unknown IDs remain available for custom endpoints and future snapshots.
    Ok(())
}

pub fn supports_batch(provider: &str, id: &str) -> bool {
    !id.trim().is_empty()
        && !catalog()
            .retired
            .iter()
            .any(|m| m.provider == provider && m.id == id.trim())
        && provider_model(provider, id).is_none_or(|m| m.modes.iter().any(|mode| mode == "batch"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn qwen_hints_follow_each_pass_and_normalize_free_text() {
        let rt = "qwen-audio-4-asr-streaming";
        let batch = "qwen-audio-4-asr";
        assert_eq!(LANGUAGES.qwen_audio(rt).len(), 30);
        assert_eq!(LANGUAGES.qwen_audio(batch).len(), 59);
        let raw = "auto, ZH，en zh、tr;fil, ja";
        assert_eq!(qwen_audio_hints(rt, raw), ["zh", "en", "tl"]);
        assert_eq!(qwen_audio_hints(batch, raw), ["zh", "en", "tr", "tl"]);
        assert_eq!(qwen_audio_hints("qwen-audio-3.1-asr-flash", "tr"), ["tr"]);
        assert!(qwen_audio_hints("qwen-audio-3.0-asr-flash", "tr").is_empty());
        assert!(qwen_audio_hints(rt, "auto, bogus").is_empty());
        assert_eq!(qwen_single_language("tl"), Some("fil"));
        assert_eq!(qwen_single_language("zh, en"), None);
    }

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
            "gemini-3.5-transcribe-live",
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
    fn retirement_does_not_claim_unknown_ids_or_other_providers() {
        assert!(validate_model("custom", "gemini-3.1-flash-lite-preview", "batch").is_ok());
        assert!(
            validate_model(
                "gemini",
                "gemini-3.1-flash-lite-preview-my-deployment",
                "batch"
            )
            .is_ok()
        );
    }

    #[test]
    fn retired_ids_are_not_presets_or_defaults() {
        for retired in &catalog().retired {
            assert!(
                !catalog()
                    .models
                    .iter()
                    .any(|model| model.provider == retired.provider && model.id == retired.id)
            );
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
    fn catalog_ids_are_unique_per_provider() {
        let mut seen = std::collections::HashSet::new();
        for m in &catalog().models {
            assert!(seen.insert((&m.provider, &m.id)));
        }
    }
}
