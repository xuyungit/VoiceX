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
    note: Option<String>,
    status: Option<String>,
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
            || id
                .strip_prefix(&self.id)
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

/// Use the same history label for native and Tauri sessions.
pub(crate) fn qwen_batch_history_model(realtime: Option<&str>, batch: &str) -> String {
    match realtime {
        Some(model) => format!("Qwen / {model} + batch refine({batch})"),
        None => format!("Qwen / {batch}"),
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
        .filter(move |m| m.provider == provider && m.modes.iter().any(|v| v == mode))
        .map(|m| m.id.as_str())
}

pub fn option_details(provider: &str, id: &str) -> (Option<&'static str>, bool) {
    catalog()
        .models
        .iter()
        .find(|m| m.provider == provider && m.id == id)
        .map(|m| (m.note.as_deref(), m.status.as_deref() == Some("legacy")))
        .unwrap_or_default()
}

pub fn funasr_capabilities(id: &str) -> Option<(bool, bool)> {
    let model = provider_model("funasr", id)?;
    Some((model.supports_context?, model.supports_hotword?))
}
