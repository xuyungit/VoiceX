//! The shared, v0.23.0-compatible settings document. GPUI-only preferences
//! are separate user_config entries and are never serialized here.
pub mod asr;
pub mod hotkey;
pub mod llm;
pub mod services;

use llm::LLMApiMode;
pub use llm::OpenAiServiceTier;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    sync::LazyLock,
};

type PromptTemplates = BTreeMap<String, BTreeMap<String, String>>;
pub(crate) static DEFAULT_PROMPTS: LazyLock<PromptTemplates> = LazyLock::new(|| {
    let mut prompts: PromptTemplates = serde_json::from_str(include_str!(
        "../../../../assets/config/llm/default_prompts.json"
    ))
    .expect("bundled prompts");
    // Expand once so editing, reset, sync and reading all see the same complete defaults.
    let format = prompts
        .remove("ttsSpokenFormat")
        .expect("spoken formatting rules");
    for key in ["ttsPreprocess", "ttsTranslate"] {
        for (lang, prompt) in prompts.get_mut(key).expect("reading prompt") {
            prompt.push_str("\n\n");
            prompt.push_str(&format[lang]);
        }
    }
    prompts
});

pub fn is_builtin_prompt(key: &str, value: &str) -> bool {
    value.trim().is_empty()
        || DEFAULT_PROMPTS
            .get(key)
            .is_some_and(|langs| langs.values().any(|v| v.trim() == value.trim()))
}

pub fn default_prompt(key: &str, ui_language: &str) -> &'static str {
    let language =
        if crate::ui_locale::resolve_ui_locale(ui_language) == crate::ui_locale::LOCALE_ZH_CN {
            "zh"
        } else {
            "en"
        };
    &DEFAULT_PROMPTS[key][language]
}

impl AppSettings {
    /// Never translate user-edited prompts.
    pub fn localize_default_prompts(&mut self) {
        for (key, value) in [
            ("assistant", &mut self.llm_prompt_template),
            ("translation", &mut self.translation_prompt_template),
            ("ttsTranslate", &mut self.tts_translate_prompt_template),
            ("ttsPreprocess", &mut self.tts_preprocess_prompt_template),
        ] {
            if is_builtin_prompt(key, value) {
                default_prompt(key, &self.ui_language).clone_into(value);
            }
        }
    }
}
const PROVIDER_VOLCENGINE: &str = "volcengine";
const APP_USER_MODEL_ID_MATCH: &str = "app_user_model_id";
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TextInjectionAppOverride {
    pub platform: String,
    pub app_name: String,
    pub match_kind: String,
    pub match_value: String,
    pub mode: String,
    /// Keep the injected text on the clipboard after pasting instead of
    /// restoring the previous content. Only meaningful in pasteboard mode,
    /// and only intended for targets that bridge the clipboard over a
    /// variable-latency channel (e.g. remote-desktop clients), where a timed
    /// restore can race the bridge and is not safe to perform. Defaults to
    /// false: ordinary apps get the backup → paste → restore behavior.
    #[serde(default)]
    pub skip_clipboard_restore: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Detail {
    Brief,
    Standard,
    Detailed,
}

/// Store the preference, so changing the UI language also changes future summaries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SummaryLanguage {
    Ui,
    Source,
    #[serde(untagged)]
    Fixed(String),
}

#[derive(Deserialize)]
pub struct SpeechModel {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize)]
pub struct SpeechCatalog {
    pub models: Vec<SpeechModel>,
    pub voices: Vec<String>,
}

#[derive(Deserialize)]
pub struct SpeechVoice {
    pub id: String,
    pub name: String,
    pub language: String,
    pub locale: String,
}
pub static ASSEMBLYAI_VOICES: LazyLock<Vec<SpeechVoice>> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../../assets/config/reading/assemblyai.json"
    ))
    .expect("AssemblyAI voices")
});

// Aura-2 voices from https://api.deepgram.com/v1/models, default first.
pub static DEEPGRAM_VOICES: LazyLock<Vec<SpeechVoice>> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../../assets/config/reading/deepgram.json"
    ))
    .expect("Deepgram voices")
});

// https://developers.deepgram.com/docs/flux-tts/voices (not listed by /v1/models).
static DEEPGRAM_FLUX_VOICES: LazyLock<Vec<SpeechVoice>> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../../assets/config/reading/deepgram_flux.json"
    ))
    .expect("Deepgram Flux voices")
});

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum DeepgramTtsModel {
    #[default]
    #[serde(rename = "aura-2")]
    Aura2,
    #[serde(rename = "flux")]
    Flux,
}

impl DeepgramTtsModel {
    pub const ALL: [Self; 2] = [Self::Aura2, Self::Flux];

    pub fn id(self) -> &'static str {
        match self {
            Self::Aura2 => "aura-2",
            Self::Flux => "flux",
        }
    }

    pub fn voices(self) -> &'static [SpeechVoice] {
        match self {
            Self::Aura2 => &DEEPGRAM_VOICES,
            Self::Flux => &DEEPGRAM_FLUX_VOICES,
        }
    }
}

// Both models use the same voice IDs. The first entries are the defaults.
pub static GEMINI_TTS: LazyLock<SpeechCatalog> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../../assets/config/reading/gemini.json"
    ))
    .expect("bundled Gemini TTS catalog")
});

pub static OPENAI_TTS: LazyLock<SpeechCatalog> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../../assets/config/reading/openai.json"
    ))
    .expect("bundled OpenAI TTS catalog")
});

pub mod seed_model;
pub use seed_model::{DEFAULT_RESOURCE_ID, SeedTtsModel};
pub const QWEN_AUDIO_4_DEFAULT_VOICE: &str = "suhuaining_v4";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadingLimits {
    default_read_max_chars: usize,
    default_translate_max_chars: usize,
    default_summary_max_chars: usize,
}
static LIMITS: LazyLock<ReadingLimits> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../../assets/config/reading/limits.json"
    ))
    .expect("reading limits")
});

fn first_local_model(catalog: &str) -> String {
    let data: serde_json::Value = serde_json::from_str(catalog).expect("bundled local models");
    data["models"][0]["id"]
        .as_str()
        .expect("local model ID")
        .to_owned()
}
pub const DEFAULT_TINYASR_LANGUAGE: &str = "zh-Hans";
pub const DEFAULT_X_ASR_IDLE_MINUTES: u16 = 30;
pub const DEFAULT_X_ASR_THREADS: u8 = 1;
pub const DEFAULT_X_ASR_PATHS: u8 = 4;
pub const DEFAULT_X_ASR_HOTWORD_SCORE: f32 = 2.5;
pub const DEFAULT_QWEN_MLX_REFRESH_MS: u16 = 500;
pub const DEFAULT_QWEN_MLX_ROLLBACK_TOKENS: u8 = 6;
pub const DEFAULT_TRANSCRIBE_LOCAL_IDLE_MINUTES: u16 = 5;

// Saved profiles predating this field used the original enabled default.
fn legacy_recording_ready_sound() -> bool {
    true
}

/// Sparse per-language exceptions for a compatible voice catalogue.
#[derive(Default, Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct ReadingVoices {
    pub automatic: Option<bool>,
    /// Explicitly added rows, including those left on automatic.
    #[serde(skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub pinned: std::collections::BTreeSet<String>,
    pub languages: BTreeMap<String, String>,
    pub translations: BTreeMap<String, String>,
    pub summaries: BTreeMap<String, String>,
    /// Voice IDs are local to the model and (for cloud voices) its connection.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub speeds: BTreeMap<String, VoiceSpeed>,
}

/// Absolute percentages. A stored 100 stays at 1x even when the parent changes.
#[derive(Default, Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct VoiceSpeed {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub general: Option<u16>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub languages: BTreeMap<String, u16>,
}

impl VoiceSpeed {
    pub fn resolve(&self, language: &str) -> Option<u16> {
        self.languages.get(language).copied().or(self.general)
    }

    pub fn is_empty(&self) -> bool {
        self.general.is_none() && self.languages.is_empty()
    }
}

impl ReadingVoices {
    pub fn set_speed(&mut self, voice: String, speed: VoiceSpeed) {
        if speed.is_empty() {
            self.speeds.remove(&voice);
        } else {
            self.speeds.insert(voice, speed);
        }
    }
}

// Older releases shared a catalogue key between sizes of the same model.
// Attribute an existing choice to the active model of that connection only.
pub fn migrate_voice_scopes(value: &mut serde_json::Value) -> bool {
    use serde_json::Value;
    fn rekey(map: &mut Value, old: &str, key: String) -> bool {
        let Some(obj) = map.as_object_mut() else {
            return false;
        };
        let Some(row) = obj.remove(old) else {
            return false;
        };
        obj.entry(key).or_insert(row);
        true
    }
    // Regional writing targets use the same spoken Chinese preference.
    // Preserve a previously explicit generic choice, then prefer zh-CN.
    fn merge_chinese(row: &mut Value) -> bool {
        let mut changed = false;
        for field in ["languages", "translations", "summaries"] {
            if let Some(map) = row.get_mut(field) {
                for alias in ["zh-CN", "zh-TW"] {
                    changed |= rekey(map, alias, "zh".into());
                }
            }
        }
        changed
    }
    let mut changed = false;
    if let Some(rows) = value
        .get_mut("ttsVoicePreferences")
        .and_then(Value::as_object_mut)
    {
        for row in rows.values_mut() {
            changed |= merge_chinese(row);
        }
    }
    if let Some(accounts) = value
        .get_mut("services")
        .and_then(|v| v.get_mut("preferences"))
        .and_then(Value::as_object_mut)
    {
        for prefs in accounts.values_mut().filter_map(Value::as_object_mut) {
            for (key, row) in prefs {
                if key.starts_with("voices/") {
                    changed |= merge_chinese(row);
                }
            }
        }
    }
    for (provider, field, default) in [
        ("openai", "openaiTtsModel", OPENAI_TTS.models[0].id.as_str()),
        ("gemini", "geminiTtsModel", GEMINI_TTS.models[0].id.as_str()),
        ("qwen-mlx-tts", "qwenTtsModel", "0.6b"),
    ] {
        let model = value[field].as_str().unwrap_or(default);
        let key = format!("{provider}:{model}");
        for group in ["ttsVoicePreferences", "ttsTranslateVoiceOverrides"] {
            if let Some(map) = value.get_mut(group) {
                changed |= rekey(map, provider, key.clone());
            }
        }
        if let Some(accounts) = value
            .get_mut("services")
            .and_then(|v| v.get_mut("preferences"))
            .and_then(Value::as_object_mut)
        {
            for prefs in accounts.values_mut() {
                let model = prefs[field].as_str().unwrap_or(default).to_owned();
                for prefix in ["voice/", "voices/"] {
                    let old = format!("{prefix}{provider}");
                    changed |= rekey(prefs, &old, format!("{old}:{model}"));
                }
            }
        }
    }
    changed
}

pub fn migrate_reading_voices(value: &mut serde_json::Value) -> bool {
    let mut changed = false;
    if value.is_object() && value.get("ttsVoicePreferences").is_none() {
        let target = value
            .get("ttsTranslateTargetLanguage")
            .and_then(|v| v.as_str())
            .unwrap_or("en")
            .to_owned();
        value["ttsLegacyVoiceTarget"] = target.into();
        value["ttsVoicePreferences"] = serde_json::json!({});
        changed = true;
    }
    // Match historical built-ins byte for byte. Even a one-character edit is custom.
    for (key, field) in [
        ("ttsPreprocess", "ttsPreprocessPromptTemplate"),
        ("ttsTranslate", "ttsTranslatePromptTemplate"),
    ] {
        use sha2::{Digest, Sha256};
        let Some(text) = value.get(field).and_then(|v| v.as_str()) else {
            continue;
        };
        if is_builtin_prompt(key, text) {
            continue;
        }
        let old = format!("{:x}", Sha256::digest(text.as_bytes()));
        let lang = match (key, old.as_str()) {
            (
                "ttsPreprocess",
                "e67a180eedc3fe0ddb71c2adbc6a82bf175527e5c317990903a2e680374e3d00"
                | "be9f73ec0c956ead4e65939f4e22c460870d55bc7e2ec44bc639cb23494379a5",
            ) => "zh",
            (
                "ttsPreprocess",
                "3aec09e62e99d3ebdc412067742c303d6c5a658a31b331b26fe4c6c9f45e7ba5"
                | "64bc0e125e6e02310757689bca6a68d6cf471ceb8699185eceebcaa3133d8e60",
            ) => "en",
            (
                "ttsTranslate",
                "8bc44453a3ff6fe03764e2656ff98b55ba4fc608083e129b5d7c0113b7a85691"
                | "2ce50875d3fca0b3148e2972342d7a85db1bb0391cf988d17d2c30029c765bb1",
            ) => "zh",
            (
                "ttsTranslate",
                "ff7b85f33dd2ef9866caf380957b5e866dc63b1766dd2cdb9923b82ed41a9ed6"
                | "94eeb02080f9b83dfa026854a70a0bf06b11f5d2e368b689dd47ddbf8b880703",
            ) => "en",
            _ => continue,
        };
        value[field] = DEFAULT_PROMPTS[key][lang].clone().into();
        changed = true;
    }
    changed
}

/// Application settings
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AppSettings {
    pub services: services::Services,
    pub ui_language: String, // "system" | "zh-CN" | "en-US"
    pub ui_theme: String,    // "system" | "light" | "dark"
    pub model_defaults_version: u32,
    /// 1 once a missing `hotkey_config` means today's default
    /// ([`migrate_hotkey_defaults`]). Absent in blobs from older versions.
    pub hotkey_defaults_version: u32,

    // ASR settings
    pub asr_provider_type: String, // "volcengine" | "google" | "funasr" | "qwen" | "gemini" | "gemini-live" | "cohere" | "openai" | "elevenlabs" | "assemblyai" | "deepgram" | "soniox" | "stepaudio" | "mimo" | "coli"
    pub asr_app_key: String,
    pub asr_access_key: String,
    pub asr_resource_id: String,
    pub asr_ws_url: String,
    pub enable_nonstream: bool,
    // Existing profiles keep the previous upload limit until explicitly expanded.
    #[serde(default)]
    pub volcengine_extended_hotwords: bool,
    pub end_window_size: Option<u32>,
    pub force_to_speech_time: Option<u32>,
    pub enable_ddc: bool,
    pub enable_asr_context: bool,
    pub asr_dictionary_enabled: BTreeMap<String, bool>,

    // ASR Provider: Google Cloud Speech-to-Text V2
    pub google_stt_api_key: String,
    pub google_stt_project_id: String,
    pub google_stt_language_code: String,
    pub google_stt_location: String,
    pub google_stt_endpointing: String, // "supershort" | "short" | "standard"
    pub google_stt_phrase_boost: f32,

    // ASR Provider: DashScope Fun-ASR realtime
    pub funasr_api_key: String,
    pub funasr_model: String,
    pub funasr_ws_url: String,
    pub funasr_language: String,

    // ASR Provider: Qwen Realtime ASR
    pub qwen_asr_api_key: String,
    pub qwen_asr_recognition_mode: String, // "realtime" | "batch"
    pub qwen_asr_model: String,
    pub qwen_asr_batch_model: String,
    pub qwen_asr_ws_url: String,
    pub qwen_asr_workspace_id: String,
    pub qwen_asr_language: String,
    pub qwen_asr_post_recording_refine: bool,
    pub qwen_asr_vocabulary_id: String,
    pub qwen_asr_hotword_weight: u32,
    pub qwen_asr_semantic_punctuation_enabled: bool,
    pub qwen_asr_native_polish: bool,
    pub qwen_asr_pickup_scene: asr::QwenPickupScene,
    pub qwen_asr_max_sentence_silence_ms: u32,
    pub qwen_asr_heartbeat: bool,

    // Legacy Gemini speech key. Reading and recognition can bind separate connections.
    pub gemini_api_key: String,
    pub gemini_model: String,
    pub gemini_live_model: String,
    pub gemini_language: String,
    pub gemini_recognition_mode: String, // "batch" | "realtime"
    pub gemini_post_recording_refine: String, // "off" | "batch_refine"

    // ASR Provider: Cohere Audio Transcription
    pub cohere_api_key: String,
    pub cohere_model: String,
    pub cohere_language: String,

    // ASR Provider: OpenAI Audio Transcription
    pub openai_asr_api_key: String,
    pub openai_asr_model: String,
    pub openai_asr_refine_model: String,
    pub openai_asr_base_url: String,
    pub openai_asr_language: String,
    pub openai_asr_prompt: String,
    pub openai_asr_mode: String, // "batch" | "realtime"
    // "" | "minimal" | "low" | "medium" | "high" | "xhigh" (realtime only)
    pub openai_asr_delay: String,
    pub openai_asr_post_recording_refine: String, // "off" | "batch_refine"

    // ASR Provider: ElevenLabs Speech-to-Text
    pub elevenlabs_api_key: String,
    pub elevenlabs_recognition_mode: String, // "realtime" | "batch"
    pub elevenlabs_post_recording_refine: String, // "off" | "batch_refine"
    pub elevenlabs_realtime_model: String,
    pub elevenlabs_batch_model: String,
    pub elevenlabs_language: String,
    pub elevenlabs_enable_keyterms: bool, // Legacy fallback for asr_dictionary_enabled.

    pub assemblyai_api_key: String,
    pub assemblyai_region: String,
    pub assemblyai_model: String,
    pub assemblyai_language: String,
    pub assemblyai_preview: bool,
    pub assemblyai_tts_language: String,
    pub assemblyai_tts_voice: String,
    pub assemblyai_tts_rate: f32,
    pub assemblyai_tts_volume: f32,

    // Deepgram streaming ASR and TTS
    pub deepgram_api_key: String,
    pub deepgram_model: String,
    pub deepgram_language: String,
    pub deepgram_language_hints: String,
    pub deepgram_tts_model: DeepgramTtsModel,
    pub deepgram_tts_voice: String,
    pub deepgram_tts_flux_voice: String,
    pub deepgram_tts_rate: f32,
    pub deepgram_tts_volume: f32,

    // ASR Provider: Soniox
    pub soniox_api_key: String,
    pub soniox_model: String,
    pub soniox_language: String,
    pub soniox_max_endpoint_delay_ms: Option<u32>,

    // ASR Provider: StepAudio
    pub stepaudio_api_key: String,
    pub stepaudio_model: String,
    pub stepaudio_base_url: String,
    pub stepaudio_language: String,

    pub baidu_api_key: String,

    // ASR Provider: Tencent Cloud realtime ASR
    pub tencent_asr_app_id: String,
    pub tencent_asr_secret_id: String,
    pub tencent_asr_secret_key: String,
    pub tencent_asr_model: String,

    // ASR Provider: Xiaomi MiMo
    pub mimo_api_key: String,
    pub mimo_model: String,
    pub mimo_base_url: String,
    pub mimo_language: String,

    pub tinyasr_language: String,
    pub tinyasr_idle_minutes: u16,
    // X-ASR retains weights after a dictation. Zero keeps them until switching away.
    pub x_asr_idle_minutes: u16,
    pub x_asr_threads: u8,
    pub x_asr_paths: u8,
    pub x_asr_hotword_score: f32,
    pub qwen_mlx_refresh_ms: u16,
    pub qwen_mlx_rollback_tokens: u8,
    pub qwen_mlx_matched_only: bool,

    // Local ASR Provider: bundled Qwen3-ASR
    pub qwen_local_model: String,
    pub qwen_local_language: String,
    pub qwen_local_use_dictionary: bool, // Legacy fallback for asr_dictionary_enabled.

    // Local ASR Provider: cross-platform transcribe.cpp (GGUF)
    pub transcribe_local_model: String,
    pub transcribe_local_language: String,
    pub transcribe_local_idle_minutes: u16,
    // Local ASR Provider: `coli`
    pub coli_command_path: String,
    pub coli_sensevoice_model_path: String,
    pub coli_language: String,
    pub coli_use_vad: bool,
    pub coli_asr_interval_ms: u32,
    pub coli_final_refinement_mode: String, // "off" | "sensevoice" | "whisper"
    pub coli_realtime: bool,                // true = streaming (default), false = batch mode

    // LLM settings
    pub enable_llm_correction: bool,
    pub llm_provider_type: String, // "volcengine" | "openai" | "qwen" | "deepseek" | "gemini" | "anthropic" | "custom"
    pub llm_prompt_template: String,
    pub translation_prompt_template: String,
    pub enable_llm_history_context: bool,
    pub translation_enabled: bool,
    pub translation_trigger_mode: String, // "double_tap" | "off"
    pub translation_target_language: String, // "en"
    pub double_tap_window_ms: u32,

    // LLM Provider: Volcengine
    pub llm_volcengine_base_url: String,
    pub llm_volcengine_api_key: String,
    pub llm_volcengine_model: String,
    /// Reasoning for the Volcengine provider, in `ReasoningChoice::from_setting`'s
    /// spelling: `None`/blank asks for the lowest the endpoint accepts.
    pub llm_volcengine_reasoning_effort: Option<String>,

    // LLM Provider: OpenAI
    pub llm_openai_base_url: String,
    pub llm_openai_api_key: String,
    pub llm_openai_model: String,
    pub llm_openai_service_tier: OpenAiServiceTier,
    /// Reasoning for the OpenAI provider; `None`/blank asks for the lowest the
    /// model accepts, which is no field at all for one that does not reason.
    #[serde(default)]
    pub llm_openai_reasoning_effort: Option<String>,

    // LLM Provider: Qwen (DashScope)
    pub llm_qwen_base_url: String,
    pub llm_qwen_api_key: String,
    pub llm_qwen_model: String,
    #[serde(default)]
    pub llm_qwen_reasoning_effort: Option<String>,

    // LLM Provider: DeepSeek (official OpenAI-compatible API)
    pub llm_deepseek_base_url: String,
    pub llm_deepseek_api_key: String,
    pub llm_deepseek_model: String,
    #[serde(default)]
    pub llm_deepseek_reasoning_effort: Option<String>,

    // LLM Provider: Gemini (Google Generative AI)
    pub llm_gemini_base_url: String,
    pub llm_gemini_api_key: String,
    pub llm_gemini_model: String,
    #[serde(default)]
    pub llm_gemini_reasoning_effort: Option<String>,

    // LLM Provider: Anthropic (native Messages API)
    pub llm_anthropic_base_url: String,
    pub llm_anthropic_api_key: String,
    pub llm_anthropic_model: String,
    #[serde(default)]
    pub llm_anthropic_reasoning_effort: Option<String>,

    // LLM Provider: Custom (multiple named OpenAI-compatible endpoints)
    pub llm_custom_endpoints: Vec<CustomLlmEndpoint>,
    pub llm_active_custom_endpoint_id: String,

    // Hotkey settings
    pub hotkey_config: Option<String>,
    pub hold_threshold_ms: u32,
    pub max_recording_minutes: u32,

    // Selected-text reading (TTS) — settings that belong to the feature rather
    // than to any engine. Everything an engine can be told to do lives in that
    // engine's own block below, including rate and volume: providers differ in
    // baseline speed and loudness, so a shared value would force a compromise
    // between them, and the split removes the "is this shared or specific?"
    // question entirely for every provider added later.
    pub tts_enabled: bool,
    pub tts_provider_type: String, // "system" | "volcengine" | "aliyun" | "assemblyai" | "deepgram" | "gemini" | "openai" | "mimo" | "deepseek" | "azure" | "edge" | "neutts" | "qwen-mlx-tts"
    /// `None` means the built-in default binding (Option+Command+R on macOS,
    /// Ctrl+Alt+Win+R on Windows).
    pub tts_hotkey_config: Option<String>,
    /// Compatibility mode: fall back to a synthetic Cmd-C when the
    /// Accessibility path comes up empty. Turning it off loses Safari and
    /// VS Code (plan §5.1); every other P0 application reads via AX.
    pub tts_clipboard_fallback: bool,
    /// When a reading key finds no selection it can read, read the clipboard
    /// instead: copy first, then press the key. Applies to both reading keys.
    /// Not to be confused with `tts_clipboard_fallback` above, which is a way
    /// of reading the *selection* through a synthesized copy.
    pub tts_clipboard_when_no_selection: bool,
    /// Maximum input characters for plain reading; zero means unlimited.
    pub tts_read_max_chars: usize,
    pub tts_summary_enabled: bool,
    pub tts_summary_hotkey_config: Option<String>,
    pub tts_summary_max_chars: usize,
    pub tts_summary_language: SummaryLanguage,
    pub tts_summary_detail: Detail,
    /// None follows the built-in template for the current UI language.
    pub tts_summary_prompt_template: Option<String>,

    // Translate-and-read: one LLM call between the selection and the engine.
    // Prefixed `tts_translate_*` to stay apart from dictation's
    // `translation_*`, a different feature with its own prompt and pipeline.
    pub tts_translate_enabled: bool,
    /// `None` means the built-in default binding (Option+Command+T).
    pub tts_translate_hotkey_config: Option<String>,
    /// `auto`, or a code from `tts::llm_stage::LANGUAGES`.
    pub tts_translate_source_language: String,
    pub tts_translate_target_language: String,
    pub tts_translate_max_chars: usize,
    pub tts_translate_prompt_template: String,
    /// Model defaults shared across connections. Unset models keep their legacy engine rate.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub tts_model_speeds: BTreeMap<String, u16>,
    /// Active catalogues. Account-specific choices move with their service binding.
    pub tts_voice_preferences: BTreeMap<String, ReadingVoices>,
    /// Empty on fresh profiles. Anchors old overrides, including saved connections.
    pub tts_legacy_voice_target: String,
    pub tts_translate_voice_overrides: BTreeMap<String, String>,
    pub tts_translate_copy_to_clipboard: bool,
    pub tts_translate_save_history: bool,
    /// Which LLM the reading features call: `follow` (the LLM page's active
    /// provider), a provider name, or `custom:<id>`. Shared by translation,
    /// summary and the plain-reading preprocessor.
    pub tts_llm_provider_key: String,
    /// Plain reading sends the text through the LLM first (format cleanup,
    /// no translation). Off by default: it adds a round trip before speech.
    pub tts_preprocess_enabled: bool,
    pub tts_preprocess_prompt_template: String,
    /// Show captions during reading.
    pub tts_captions_enabled: bool,

    // TTS Provider: local NeuTTS
    pub neutts_voice: String,
    pub neutts_english_voice: String,
    pub neutts_dual: bool,
    pub neutts_rate: f32,
    pub neutts_volume: f32,
    pub qwen_tts_model: String,
    pub qwen_tts_voice: String,
    pub qwen_tts_language: String,
    pub qwen_tts_style: String,
    pub qwen_tts_instruction: String,
    pub qwen_tts_speed_percent: u16,
    pub qwen_tts_volume: f32,

    // TTS Provider: macOS system voice
    /// Voice identifier; empty means "whatever the engine picks".
    pub system_tts_voice_id: String,
    /// Normalized 0.0..=1.0 speaking rate. The UI shows a 0.5x–2x multiplier
    /// around the engine default, which is 0.5 on this scale.
    pub system_tts_rate: f32,
    pub system_tts_volume: f32,
    /// Pitch multiplier in the engine's own 0.5..=2.0 scale; 1.0 is neutral.
    pub system_tts_pitch: f32,

    // TTS Provider: Volcengine (Doubao Seed-TTS)
    pub volc_tts_model: SeedTtsModel,
    /// API key from the Doubao Voice console.
    pub volc_tts_api_key: String,
    /// The model string, not the console's instance id (plan §5.4).
    pub volc_tts_resource_id: String,
    pub volc_tts_speaker: String,
    pub volc_tts_speaker_v3: String,
    pub volc_tts_pitch_v3: i32,
    pub volc_tts_instruction_v3: String,
    /// Normalized like the system rate, mapped to the selected model’s scale.
    pub volc_tts_rate: f32,
    pub volc_tts_volume: f32,

    // TTS Provider: Alibaba Cloud Model Studio (百炼)
    /// A Model Studio key, the same kind the Qwen ASR provider takes. Stored
    /// separately all the same: sharing one field would mean turning on reading
    /// silently re-points at whatever key dictation happens to be using.
    pub aliyun_tts_api_key: String,
    /// Which model family speaks. They are separate services with separate
    /// endpoints, parameter spellings, and voice tables, which the backend maps.
    pub aliyun_tts_model: String,
    /// One voice per family, because the ids are not interchangeable — each
    /// family rejects the others' outright, so a shared key would make every
    /// model switch fail until the voice was reset by hand.
    pub aliyun_tts_voice_qwen3: String,
    pub aliyun_tts_voice_qwen_audio: String,
    /// `qwen-audio-3.1-tts-flash` rejects every 3.0 id, so it gets its own.
    /// Serializes as `aliyunTtsVoiceQwenAudio31`.
    pub aliyun_tts_voice_qwen_audio31: String,
    pub aliyun_tts_voice_qwen_audio4: String,
    /// Underscore before `voice` so serde camelCase matches the persisted key
    /// `aliyunTtsVoiceCosyVoice`. `cosyvoice` as one word serializes as
    /// `Cosyvoice` and the picker writes a field the backend never reads —
    /// every request then falls back to the default speaker.
    pub aliyun_tts_voice_cosy_voice: String,
    /// Designed or cloned voice id for `cosyvoice-v3.5-flash`. Same serde
    /// spelling trap as the v3 field: `cosy_voice_v35` keeps the `V` capital
    /// so the persisted key is `aliyunTtsVoiceCosyVoiceV35`.
    pub aliyun_tts_voice_cosy_voice_v35: String,
    /// Natural-language style instruction, sent to the models that accept one
    /// (Qwen-Audio, CosyVoice v3.5). Empty sends none.
    pub aliyun_tts_instruction: String,
    /// Normalized like the system voice's. Every family takes the same
    /// 0.5..=2.0 multiplier, so one pair covers them.
    pub aliyun_tts_rate: f32,
    pub aliyun_tts_volume: f32,

    pub openai_tts_model: String,
    pub openai_tts_voice: String,
    pub openai_tts_instruction: String,
    pub openai_tts_rate: f32,
    pub openai_tts_volume: f32,

    pub gemini_tts_model: String,
    pub gemini_tts_voice: String,
    pub gemini_tts_instruction: String,
    pub gemini_tts_rate: f32,
    pub gemini_tts_volume: f32,

    // TTS Provider: DeepSeek (shares its API key with the LLM and ASR)
    pub deepseek_tts_voice: String,
    pub deepseek_tts_rate: f32,
    pub deepseek_tts_volume: f32,

    // TTS Provider: Xiaomi MiMo
    /// A MiMo platform key, the same kind the MiMo ASR provider takes. Stored
    /// separately for the same reason as the Alibaba pair above.
    pub mimo_tts_api_key: String,
    pub mimo_tts_voice: String,
    /// Optional natural-language style instruction, MiMo's only delivery
    /// control — the API has no speed or pitch parameter.
    pub mimo_tts_instruction: String,
    pub mimo_tts_rate: f32,
    pub mimo_tts_volume: f32,

    // TTS Provider: Azure Speech (Microsoft Cognitive Services)
    /// A Speech resource key from the Azure portal. Keys are per resource and
    /// only work in that resource's region.
    pub azure_tts_api_key: String,
    /// Azure region short name (`eastus`, `eastasia`, …). Part of the endpoint
    /// hostname, so a mismatch with the key is a 401 rather than a slow success.
    pub azure_tts_region: String,
    pub azure_tts_voice: String,
    /// Normalized like the system voice's; the backend maps it onto the SSML
    /// prosody multiplier over the same 0.5..=2.0 span.
    pub azure_tts_rate: f32,
    /// Local playback gain, like the other cloud providers.
    pub azure_tts_volume: f32,

    // Microsoft Edge online Read Aloud: no user credentials or region.
    pub edge_tts_voice: String,
    pub edge_tts_rate: f32,
    /// Pitch offset in Hz, matching Edge's prosody parameter.
    pub edge_tts_pitch_hz: i32,
    /// Local playback gain.
    pub edge_tts_volume: f32,

    // Input
    pub input_device_uid: Option<String>,
    /// Play a gentle audio cue once the microphone is open and ready for speech.
    #[serde(default = "legacy_recording_ready_sound")]
    pub play_recording_ready_sound: bool,
    /// Mute the default system output while the microphone records, and
    /// restore it afterwards (see `audio::output_mute`).
    pub mute_output_while_recording: bool,
    pub text_injection_mode: String, // "pasteboard" or "typing"
    pub text_injection_overrides: Vec<TextInjectionAppOverride>,
    /// Enable HUD transparency.
    pub hud_transparent: bool,

    // Retention
    pub audio_retention_days: u32,
    pub text_retention_days: u32,

    // Dictionary
    pub dictionary_text: String,

    // Post-processing settings
    pub remove_trailing_punctuation: bool,
    pub short_sentence_threshold: u32,
    pub remove_blank_lines: bool,
    pub replacement_rules: Vec<ReplacementRule>,

    // Diagnostics
    pub enable_diagnostics: bool,

    /// Daily background update check. Only official release builds check at
    /// all.
    pub auto_check_updates: bool,
}

/// A single named custom LLM endpoint (OpenAI-compatible or Gemini native).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomLlmEndpoint {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub api_mode: String, // "chat_completions" | "responses" | "gemini"
    /// Blank asks for the lowest reasoning known for this host and model,
    /// `server_default` sends nothing, anything else goes out as
    /// `reasoning_effort`. Endpoints differ in what they accept.
    #[serde(default)]
    pub reasoning_effort: String,
    /// JSON object merged into every request body, for knobs that have no
    /// standard spelling (`enable_thinking`, `thinking`, `max_tokens`, ...).
    #[serde(default)]
    pub extra_body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplacementRule {
    pub id: String,
    pub keyword: String,
    pub replacement: String,
    pub match_mode: String, // "exact" | "contains" | "regex"
    pub enabled: bool,
}
impl Default for AppSettings {
    fn default() -> Self {
        static QWEN: LazyLock<String> = LazyLock::new(|| {
            first_local_model(include_str!(
                "../../../../assets/config/asr/qwen_local.json"
            ))
        });
        static TRANSCRIBE: LazyLock<String> = LazyLock::new(|| {
            first_local_model(include_str!(
                "../../../../assets/config/asr/transcribe_cpp.json"
            ))
        });
        Self {
            services: Default::default(),
            ui_language: crate::ui_locale::UI_LANGUAGE_SYSTEM.to_string(),
            ui_theme: "system".to_string(),
            model_defaults_version: 1,
            hotkey_defaults_version: 1,
            asr_provider_type: "volcengine".to_string(),
            asr_app_key: String::new(),
            asr_access_key: String::new(),
            asr_resource_id: "volc.seedasr.sauc.duration".to_string(),
            asr_ws_url: asr::VOLCENGINE_ASYNC.to_string(),
            enable_nonstream: false,
            volcengine_extended_hotwords: true,
            end_window_size: Some(1400),
            force_to_speech_time: Some(3500),
            enable_ddc: true,
            enable_asr_context: false,
            asr_dictionary_enabled: BTreeMap::new(),

            google_stt_api_key: String::new(),
            google_stt_project_id: String::new(),
            google_stt_language_code: "cmn-Hans-CN, en-US".to_string(),
            google_stt_location: "us".to_string(),
            google_stt_endpointing: "supershort".to_string(),
            google_stt_phrase_boost: 8.0,
            funasr_api_key: String::new(),
            funasr_model: asr::default_model("funasr"),
            funasr_ws_url: "wss://dashscope.aliyuncs.com/api-ws/v1/inference".to_string(),
            funasr_language: String::new(),

            qwen_asr_api_key: String::new(),
            qwen_asr_recognition_mode: "realtime".to_string(),
            qwen_asr_model: asr::default_model("qwen"),
            qwen_asr_batch_model: asr::default_model("qwenBatch"),
            qwen_asr_ws_url: "wss://dashscope.aliyuncs.com/api-ws/v1/realtime".to_string(),
            qwen_asr_workspace_id: String::new(),
            qwen_asr_language: String::new(),
            qwen_asr_post_recording_refine: false,
            qwen_asr_vocabulary_id: String::new(),
            qwen_asr_hotword_weight: 4,
            qwen_asr_semantic_punctuation_enabled: false,
            qwen_asr_native_polish: false,
            qwen_asr_pickup_scene: Default::default(),
            qwen_asr_max_sentence_silence_ms: 1300,
            qwen_asr_heartbeat: false,
            gemini_api_key: String::new(),
            gemini_model: asr::default_model("gemini"),
            gemini_live_model: asr::default_model("geminiLive"),
            gemini_language: "auto".to_string(),
            gemini_recognition_mode: "batch".to_string(),
            gemini_post_recording_refine: "off".to_string(),
            cohere_api_key: String::new(),
            cohere_model: asr::default_model("cohere"),
            cohere_language: "zh".to_string(),
            openai_asr_api_key: String::new(),
            openai_asr_model: asr::default_model("openai"),
            openai_asr_refine_model: asr::default_model("openaiRefine"),
            openai_asr_base_url: "https://api.openai.com/v1".to_string(),
            openai_asr_language: String::new(),
            openai_asr_prompt: String::new(),
            openai_asr_mode: "batch".to_string(),
            openai_asr_delay: String::new(),
            openai_asr_post_recording_refine: "off".to_string(),
            elevenlabs_api_key: String::new(),
            elevenlabs_recognition_mode: "realtime".to_string(),
            elevenlabs_post_recording_refine: "off".to_string(),
            elevenlabs_realtime_model: asr::default_model("elevenlabsRealtime"),
            elevenlabs_batch_model: asr::default_model("elevenlabsBatch"),
            elevenlabs_language: String::new(),
            elevenlabs_enable_keyterms: true,
            assemblyai_api_key: String::new(),
            assemblyai_region: "us".into(),
            assemblyai_model: asr::default_model("assemblyai"),
            assemblyai_language: String::new(),
            assemblyai_preview: false,
            assemblyai_tts_language: String::new(),
            assemblyai_tts_voice: ASSEMBLYAI_VOICES[0].id.clone(),
            assemblyai_tts_rate: 0.5,
            assemblyai_tts_volume: 1.,
            deepgram_api_key: String::new(),
            deepgram_model: asr::default_model("deepgram"),
            deepgram_language: asr::DEEPGRAM_LANGUAGE.into(),
            deepgram_language_hints: String::new(),
            deepgram_tts_model: DeepgramTtsModel::default(),
            deepgram_tts_voice: DEEPGRAM_VOICES[0].id.clone(),
            deepgram_tts_flux_voice: "flux-haoran-zh".into(),
            deepgram_tts_rate: 0.5,
            deepgram_tts_volume: 1.,
            soniox_api_key: String::new(),
            soniox_model: asr::default_model("soniox"),
            soniox_language: String::new(),
            soniox_max_endpoint_delay_ms: None,
            stepaudio_api_key: String::new(),
            stepaudio_model: asr::default_model("stepaudio"),
            stepaudio_base_url: "https://api.stepfun.com/v1".to_string(),
            stepaudio_language: "auto".to_string(),
            baidu_api_key: String::new(),
            tencent_asr_app_id: String::new(),
            tencent_asr_secret_id: String::new(),
            tencent_asr_secret_key: String::new(),
            tencent_asr_model: asr::default_model("tencent"),
            mimo_api_key: String::new(),
            mimo_model: asr::default_model("mimo"),
            mimo_base_url: "https://api.xiaomimimo.com/v1".to_string(),
            mimo_language: "auto".to_string(),
            tinyasr_language: DEFAULT_TINYASR_LANGUAGE.into(),
            tinyasr_idle_minutes: 5,
            x_asr_idle_minutes: DEFAULT_X_ASR_IDLE_MINUTES,
            x_asr_threads: DEFAULT_X_ASR_THREADS,
            x_asr_paths: DEFAULT_X_ASR_PATHS,
            x_asr_hotword_score: DEFAULT_X_ASR_HOTWORD_SCORE,
            qwen_mlx_refresh_ms: DEFAULT_QWEN_MLX_REFRESH_MS,
            qwen_mlx_rollback_tokens: DEFAULT_QWEN_MLX_ROLLBACK_TOKENS,
            qwen_mlx_matched_only: false,
            qwen_local_model: QWEN.clone(),
            qwen_local_language: "Chinese".to_string(),
            qwen_local_use_dictionary: true,
            transcribe_local_model: TRANSCRIBE.clone(),
            transcribe_local_language: "Chinese".to_string(),
            transcribe_local_idle_minutes: DEFAULT_TRANSCRIBE_LOCAL_IDLE_MINUTES,
            coli_command_path: String::new(),
            coli_sensevoice_model_path: String::new(),
            coli_language: "auto".to_string(),
            coli_use_vad: true,
            coli_asr_interval_ms: 1000,
            coli_final_refinement_mode: "off".to_string(),
            coli_realtime: true,

            enable_llm_correction: false,
            llm_provider_type: "volcengine".to_string(),
            llm_prompt_template: DEFAULT_PROMPTS["assistant"]["zh"].to_string(),
            translation_prompt_template: DEFAULT_PROMPTS["translation"]["zh"].to_string(),
            enable_llm_history_context: false,
            translation_enabled: true,
            translation_trigger_mode: "double_tap".to_string(),
            translation_target_language: "en".to_string(),
            double_tap_window_ms: 400,

            llm_volcengine_base_url: "https://ark.cn-beijing.volces.com/api/v3".to_string(),
            llm_volcengine_api_key: String::new(),
            llm_volcengine_model: llm::default_volcengine_model().to_string(),
            llm_volcengine_reasoning_effort: None,

            llm_openai_base_url: llm::default_openai_base_url().to_string(),
            llm_openai_api_key: String::new(),
            llm_openai_model: llm::default_openai_model().to_string(),
            llm_openai_service_tier: OpenAiServiceTier::default(),
            llm_openai_reasoning_effort: None,

            llm_qwen_base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1".to_string(),
            llm_qwen_api_key: String::new(),
            llm_qwen_model: llm::default_qwen_model().to_string(),
            llm_qwen_reasoning_effort: None,

            llm_deepseek_base_url: llm::default_deepseek_base_url().to_string(),
            llm_deepseek_api_key: String::new(),
            llm_deepseek_model: llm::default_deepseek_model().to_string(),
            llm_deepseek_reasoning_effort: None,

            llm_gemini_base_url: llm::default_gemini_base_url().to_string(),
            llm_gemini_api_key: String::new(),
            llm_gemini_model: llm::default_gemini_model().to_string(),
            llm_gemini_reasoning_effort: None,

            llm_anthropic_base_url: "https://api.anthropic.com".to_string(),
            llm_anthropic_api_key: String::new(),
            llm_anthropic_model: "claude-haiku-5-5".to_string(),
            llm_anthropic_reasoning_effort: None,

            llm_custom_endpoints: Vec::new(),
            llm_active_custom_endpoint_id: String::new(),

            hotkey_config: None,
            hold_threshold_ms: 1000,
            max_recording_minutes: 5,

            tts_enabled: true,
            tts_provider_type: default_tts_provider_type().to_string(),
            tts_hotkey_config: None,
            tts_clipboard_fallback: true,
            tts_clipboard_when_no_selection: true,
            tts_read_max_chars: LIMITS.default_read_max_chars,
            tts_summary_enabled: false,
            tts_summary_hotkey_config: None,
            tts_summary_max_chars: LIMITS.default_summary_max_chars,
            tts_summary_language: SummaryLanguage::Ui,
            tts_summary_detail: Detail::Standard,
            tts_summary_prompt_template: None,

            tts_translate_enabled: true,
            tts_translate_hotkey_config: None,
            tts_translate_source_language: "auto".to_string(),
            tts_translate_target_language: "en".to_string(),
            tts_translate_max_chars: LIMITS.default_translate_max_chars,
            tts_translate_prompt_template: DEFAULT_PROMPTS["ttsTranslate"]["zh"].to_string(),
            tts_model_speeds: BTreeMap::new(),
            tts_voice_preferences: BTreeMap::new(),
            tts_legacy_voice_target: String::new(),
            tts_translate_voice_overrides: BTreeMap::new(),
            tts_translate_copy_to_clipboard: false,
            tts_translate_save_history: true,
            tts_llm_provider_key: "follow".to_string(),
            tts_preprocess_enabled: false,
            tts_preprocess_prompt_template: DEFAULT_PROMPTS["ttsPreprocess"]["zh"].to_string(),
            tts_captions_enabled: true,

            neutts_voice: "mei".into(),
            neutts_english_voice: "amelia".into(),
            neutts_dual: true,
            neutts_rate: 0.5,
            neutts_volume: 1.0,
            qwen_tts_model: "0.6b".into(),
            qwen_tts_voice: "Serena".into(),
            qwen_tts_language: "auto".into(),
            qwen_tts_style: "technical".into(),
            qwen_tts_instruction: String::new(),
            qwen_tts_speed_percent: 120,
            qwen_tts_volume: 1.0,
            system_tts_voice_id: String::new(),
            // 0.5 is AVSpeechUtteranceDefaultSpeechRate, i.e. the 1x mark.
            system_tts_rate: 0.5,
            system_tts_volume: 1.0,
            system_tts_pitch: 1.0,

            volc_tts_model: SeedTtsModel::default(),
            volc_tts_api_key: String::new(),
            volc_tts_resource_id: DEFAULT_RESOURCE_ID.to_string(),
            volc_tts_speaker: SeedTtsModel::V2.default_speaker().to_string(),
            volc_tts_speaker_v3: SeedTtsModel::V3.default_speaker().to_string(),
            volc_tts_pitch_v3: 0,
            volc_tts_instruction_v3: String::new(),
            volc_tts_rate: 0.5,
            volc_tts_volume: 1.0,

            aliyun_tts_api_key: String::new(),
            aliyun_tts_model: "qwen-audio-3.1-tts-flash".to_string(),
            aliyun_tts_voice_qwen3: "Cherry".to_string(),
            aliyun_tts_voice_qwen_audio: "longanfengyue".to_string(),
            aliyun_tts_voice_qwen_audio31: "anxiaolan_v3.1".to_string(),
            aliyun_tts_voice_qwen_audio4: QWEN_AUDIO_4_DEFAULT_VOICE.into(),
            aliyun_tts_voice_cosy_voice: "longanyang".to_string(),
            aliyun_tts_voice_cosy_voice_v35: String::new(),
            aliyun_tts_instruction: "语调平和，语速均匀，音量稳定，客观陈述，不夸张不起伏"
                .to_string(),
            aliyun_tts_rate: 0.5,
            aliyun_tts_volume: 1.0,
            openai_tts_model: OPENAI_TTS.models[0].id.clone(),
            openai_tts_voice: OPENAI_TTS.voices[0].clone(),
            openai_tts_instruction: String::new(),
            openai_tts_rate: 0.5,
            openai_tts_volume: 1.0,
            gemini_tts_model: GEMINI_TTS.models[0].id.clone(),
            gemini_tts_voice: GEMINI_TTS.voices[0].clone(),
            gemini_tts_instruction: String::new(),
            gemini_tts_rate: 0.5,
            gemini_tts_volume: 1.0,
            deepseek_tts_voice: "stella".to_string(),
            deepseek_tts_rate: 0.5,
            deepseek_tts_volume: 1.0,
            mimo_tts_api_key: String::new(),
            mimo_tts_voice: "mimo_default".to_string(),
            mimo_tts_instruction: String::new(),
            mimo_tts_rate: 0.5,
            mimo_tts_volume: 1.0,
            azure_tts_api_key: String::new(),
            azure_tts_region: "eastus".to_string(),
            azure_tts_voice: "zh-CN-XiaoyuMultilingualNeural".to_string(),
            azure_tts_rate: 0.5,
            azure_tts_volume: 1.0,
            edge_tts_voice: "zh-CN-XiaoxiaoNeural".to_string(),
            edge_tts_rate: 0.5,
            edge_tts_pitch_hz: 0,
            edge_tts_volume: 1.0,

            input_device_uid: None,
            play_recording_ready_sound: false,
            mute_output_while_recording: false,
            text_injection_mode: "pasteboard".to_string(),
            text_injection_overrides: Vec::new(),
            hud_transparent: false,

            audio_retention_days: 7,
            text_retention_days: 30,

            dictionary_text: String::new(),

            remove_trailing_punctuation: true,
            short_sentence_threshold: 5,
            remove_blank_lines: false,
            replacement_rules: Vec::new(),

            enable_diagnostics: false,

            auto_check_updates: true,
        }
    }
}
/// The local system voice exists only on macOS (`say` / AVSpeechSynthesizer).
const SYSTEM_VOICE_AVAILABLE: bool = cfg!(target_os = "macos");

/// The reading engine a fresh install starts with: the system voice where
/// there is one — offline, nothing to configure — and elsewhere Microsoft
/// Edge's online voices, the one network engine that needs no account or key.
pub fn default_tts_provider_type() -> &'static str {
    if SYSTEM_VOICE_AVAILABLE {
        "system"
    } else {
        "edge"
    }
}

/// Before the model picker, all configured Volcengine voices used Seed 2.0.
/// Even unused providers were serialized with their default speaker and resource.
pub fn migrate_legacy_volc_tts_model(value: &mut serde_json::Value) -> bool {
    if !value.is_object() || value.get("volcTtsModel").is_some() {
        return false;
    }
    let configured = |field: &serde_json::Value, default: &str| {
        field
            .as_str()
            .map(str::trim)
            .is_some_and(|v| !v.is_empty() && v != default)
    };
    let used_v2 = value["ttsProviderType"] == PROVIDER_VOLCENGINE
        || configured(&value["volcTtsApiKey"], "")
        || configured(&value["volcTtsSpeaker"], SeedTtsModel::V2.default_speaker())
        || configured(&value["volcTtsResourceId"], DEFAULT_RESOURCE_ID)
        || configured(
            &value["ttsTranslateVoiceOverrides"][PROVIDER_VOLCENGINE],
            "",
        );
    if used_v2 {
        value["volcTtsModel"] = serde_json::json!(SeedTtsModel::V2);
    }
    used_v2
}

/// Settings stored before reading worked on Windows carry the old shared
/// default, `system`, which never spoke there. It was nobody's choice — the
/// picker offered nothing that worked — so it becomes this platform's
/// default instead of leaving every read to fail with "no engine".
pub fn migrate_tts_provider_without_system_voice(value: &mut serde_json::Value) -> bool {
    rewrite_unavailable_system_provider(value, SYSTEM_VOICE_AVAILABLE)
}

fn rewrite_unavailable_system_provider(
    value: &mut serde_json::Value,
    system_voice_available: bool,
) -> bool {
    if system_voice_available {
        return false;
    }
    let Some(object) = value.as_object_mut() else {
        return false;
    };
    let key = "ttsProviderType";
    if object.get(key).and_then(serde_json::Value::as_str) != Some("system") {
        return false;
    }
    object.insert(key.into(), serde_json::Value::from("edge"));
    true
}

/// `minimal` was the Volcengine page's default and its way of saying "lowest".
/// It quiets Doubao Seed 2.x, but deepseek-v4-1-flash and doubao-seed-1-6-flash
/// think straight through it. The page no longer offers the value: blank asks
/// for the lowest reasoning, which on Ark is `thinking: disabled` and holds for
/// every model.
pub fn migrate_volcengine_minimal_effort(value: &mut serde_json::Value) -> bool {
    let Some(object) = value.as_object_mut() else {
        return false;
    };
    let key = "llmVolcengineReasoningEffort";
    if object
        .get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        != Some("minimal")
    {
        return false;
    }
    object.insert(key.into(), serde_json::Value::Null);
    true
}

/// Ark's 2026-09-22 notice names this replacement (including system replacement
/// at EOS). Restrict migration to the built-in field's exact old default; do not
/// rewrite custom endpoint entries, deployment IDs, URLs, or historical records.
pub fn migrate_retired_volcengine_default(value: &mut serde_json::Value) -> bool {
    let Some(object) = value.as_object_mut() else {
        return false;
    };
    let key = "llmVolcengineModel";
    let replacement = object
        .get(key)
        .and_then(serde_json::Value::as_str)
        .and_then(llm::replacement_for_retired_volcengine_default);
    let Some(replacement) = replacement else {
        return false;
    };
    object.insert(key.into(), replacement.into());
    true
}

/// The dictation default changed (Right Command on macOS). An install that
/// never chose a hotkey was using the old default, so it is written down
/// rather than swapped under the user's fingers; only new installs get the
/// new one. Runs once: a blob saved by this version carries the marker.
pub fn migrate_hotkey_defaults(value: &mut serde_json::Value) -> bool {
    let Some(object) = value.as_object_mut() else {
        return false;
    };
    match object.get("hotkeyDefaultsVersion") {
        None => {}
        Some(serde_json::Value::Number(version)) if version.as_u64() == Some(0) => {}
        _ => return false,
    }
    let legacy = hotkey::HotkeyConfiguration::legacy_default_primary();
    let unset = object
        .get("hotkeyConfig")
        .is_none_or(serde_json::Value::is_null);
    if unset && legacy != hotkey::HotkeyConfiguration::default_primary() {
        object.insert("hotkeyConfig".into(), legacy.to_storage().into());
    }
    object.insert("hotkeyDefaultsVersion".into(), 1.into());
    true
}

/// Future-shutdown defaults migrate once. Later deliberate selections of a
/// still-served legacy model must survive ordinary settings reads.
pub fn migrate_scheduled_model_defaults(value: &mut serde_json::Value) -> bool {
    match value.get("modelDefaultsVersion") {
        None => {}
        Some(serde_json::Value::Number(version)) if version.as_u64() == Some(0) => {}
        _ => return false,
    }
    if !value.is_object() {
        return false;
    }
    migrate_openai_default_model(value);
    asr::migrate_default_model_settings(value);
    value["modelDefaultsVersion"] = 1.into();
    true
}

/// Only upgrade the built-in OpenAI default on the official endpoint. Compatible
/// servers may not offer the replacement, so keep their saved model untouched.
pub fn migrate_openai_default_model(value: &mut serde_json::Value) -> bool {
    let Some(object) = value.as_object_mut() else {
        return false;
    };
    match object.get("llmOpenaiBaseUrl") {
        None => {} // Missing fields use AppSettings' official endpoint default.
        Some(serde_json::Value::String(url))
            if url.trim_end_matches('/') == llm::default_openai_base_url() => {}
        _ => return false,
    }
    let replacement = object
        .get("llmOpenaiModel")
        .and_then(serde_json::Value::as_str)
        .and_then(llm::replacement_for_previous_openai_default);
    let Some(replacement) = replacement else {
        return false;
    };
    object.insert("llmOpenaiModel".into(), replacement.into());
    true
}

/// Preserve the previous final-pass model when introducing its independent setting.
pub fn migrate_openai_refine_model(value: &mut serde_json::Value) -> bool {
    let Some(object) = value.as_object_mut() else {
        return false;
    };
    if object.contains_key("openaiAsrRefineModel") {
        return false;
    }
    let previous = object
        .get("openaiAsrModel")
        .and_then(serde_json::Value::as_str);
    // Existing configurations used the same model for live and final passes.
    // Preserve custom deployment IDs too; only known incompatible IDs change.
    let model = previous
        .filter(|id| asr::supports_batch("openai", id))
        .map(str::to_string)
        .unwrap_or_else(|| asr::default_model("openaiRefine"));
    object.insert("openaiAsrRefineModel".into(), model.into());
    true
}

/// One-time migration of the legacy single custom endpoint (`llmCustomBaseUrl`,
/// `llmCustomApiKey`, `llmCustomModel`, `llmCustomApiMode`) into the
/// `llmCustomEndpoints` array. Operates on the raw JSON before deserialization so
/// existing users keep their configured endpoint.
///
/// Returns `true` when it actually migrated something, so callers can decide
/// whether to persist the upgraded blob.
pub fn migrate_llm_custom_endpoints(value: &mut serde_json::Value) -> bool {
    let Some(obj) = value.as_object_mut() else {
        return false;
    };

    let already_migrated = obj
        .get("llmCustomEndpoints")
        .and_then(|v| v.as_array())
        .map(|arr| !arr.is_empty())
        .unwrap_or(false);
    if already_migrated {
        return false;
    }

    let read = |key: &str| -> String {
        obj.get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let base_url = read("llmCustomBaseUrl");
    let api_key = read("llmCustomApiKey");
    let model = read("llmCustomModel");

    // Nothing meaningful to migrate.
    if base_url.trim().is_empty() && api_key.trim().is_empty() && model.trim().is_empty() {
        return false;
    }

    let api_mode = LLMApiMode::from_str(&read("llmCustomApiMode"));
    let id = uuid::Uuid::new_v4().to_string();
    let name = custom_endpoint_name_from_base_url(&base_url);

    obj.insert(
        "llmCustomEndpoints".to_string(),
        serde_json::json!([{
            "id": id,
            "name": name,
            "baseUrl": base_url,
            "apiKey": api_key,
            "model": model,
            "apiMode": api_mode.as_str(),
        }]),
    );
    obj.insert(
        "llmActiveCustomEndpointId".to_string(),
        serde_json::Value::String(id),
    );
    true
}

/// Migrate a legacy non-official `llmGeminiBaseUrl` (third-party Gemini proxy or
/// relay) into a `CustomLlmEndpoint` with `apiMode: "gemini"`, keeping the
/// built-in Gemini provider strictly for Google's official endpoint.
pub fn migrate_non_official_gemini_endpoint(value: &mut serde_json::Value) -> bool {
    let Some(obj) = value.as_object_mut() else {
        return false;
    };
    let read = |key: &str| -> String {
        obj.get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let base_url = read("llmGeminiBaseUrl");
    if base_url.is_empty() || llm::is_official_gemini_base_url(&base_url) {
        return false;
    }

    let api_key = read("llmGeminiApiKey");
    let model = read("llmGeminiModel");
    let provider_type = read("llmProviderType");
    let meaningful = !api_key.is_empty()
        || provider_type == "gemini"
        || (!model.is_empty() && model != llm::default_gemini_model());

    if meaningful {
        let endpoint_model = if model.is_empty() {
            llm::default_gemini_model().to_string()
        } else {
            model
        };
        let reasoning_effort = read("llmGeminiReasoningEffort");
        let Some(endpoints) = obj
            .entry("llmCustomEndpoints")
            .or_insert_with(|| serde_json::Value::Array(Vec::new()))
            .as_array_mut()
        else {
            return false;
        };

        // Multiple deployments can share credentials. Reuse only the same request
        // configuration, and select it even when no new entry needs to be added.
        let existing = endpoints.iter().find(|item| {
            let field = |key: &str| item[key].as_str().unwrap_or_default().trim();
            item["apiMode"] == "gemini"
                && field("baseUrl") == base_url
                && field("apiKey") == api_key
                && field("model") == endpoint_model
                && field("reasoningEffort") == reasoning_effort
                && field("extraBody").is_empty()
        });
        let id = if let Some(endpoint) = existing {
            endpoint["id"].clone()
        } else {
            let id = uuid::Uuid::new_v4().to_string();
            endpoints.push(serde_json::json!({
                "id": id,
                "name": custom_endpoint_name_from_base_url(&base_url),
                "baseUrl": base_url,
                "apiKey": api_key,
                "model": endpoint_model,
                "apiMode": "gemini",
                "reasoningEffort": reasoning_effort,
                "extraBody": "",
            }));
            id.into()
        };
        if provider_type == "gemini" {
            obj.insert("llmProviderType".into(), "custom".into());
            obj.insert("llmActiveCustomEndpointId".into(), id);
        }
        obj.insert("llmGeminiApiKey".into(), String::new().into());
    }

    obj.insert(
        "llmGeminiBaseUrl".to_string(),
        serde_json::Value::String(llm::default_gemini_base_url().to_string()),
    );
    true
}

/// One-time migration for the `skipClipboardRestore` flag on
/// text-injection overrides.
///
/// Overrides created before the field existed effectively skipped the
/// clipboard restore for *every* override target. Keep that behavior only
/// for the known remote-desktop client (Windows App, bundle id
/// `com.microsoft.rdc.macos`), whose variable-latency clipboard bridge makes
/// a timed restore unsafe; all other overrides gain the normal
/// backup → paste → restore behavior. Entries that already carry the field
/// (however set) are left untouched, so users can toggle it afterwards.
///
/// Returns `true` when it actually migrated something, so callers can decide
/// whether to persist the upgraded blob.
pub fn migrate_text_injection_override_restore_flag(value: &mut serde_json::Value) -> bool {
    const RDP_BUNDLE_ID: &str = "com.microsoft.rdc.macos";

    let Some(arr) = value
        .get_mut("textInjectionOverrides")
        .and_then(|v| v.as_array_mut())
    else {
        return false;
    };

    let mut migrated = false;
    for entry in arr.iter_mut() {
        let Some(obj) = entry.as_object_mut() else {
            continue;
        };
        if obj.contains_key("skipClipboardRestore") {
            continue;
        }
        let matches_rdp = obj.get("matchKind").and_then(|v| v.as_str()) == Some("bundle_id")
            && obj
                .get("matchValue")
                .and_then(|v| v.as_str())
                .is_some_and(|v| v.trim().eq_ignore_ascii_case(RDP_BUNDLE_ID));
        if matches_rdp {
            obj.insert(
                "skipClipboardRestore".to_string(),
                serde_json::Value::Bool(true),
            );
            migrated = true;
        }
    }
    migrated
}

/// One-time migration of hotkey bindings stored while digit keys shared their
/// key codes with the special keys. Which stored values can be rewritten, and
/// why the rest keep their meaning, is
/// `HotkeyConfiguration::migrate_legacy_digit_storage`'s to say.
///
/// Returns `true` when it actually migrated something, so callers can decide
/// whether to persist the upgraded blob.
pub fn migrate_hotkey_digit_key_codes(value: &mut serde_json::Value) -> bool {
    const HOTKEY_FIELDS: [&str; 3] = [
        "hotkeyConfig",
        "ttsHotkeyConfig",
        "ttsTranslateHotkeyConfig",
    ];

    let Some(obj) = value.as_object_mut() else {
        return false;
    };

    let mut migrated = false;
    for field in HOTKEY_FIELDS {
        let rewritten = obj
            .get(field)
            .and_then(|v| v.as_str())
            .and_then(hotkey::HotkeyConfiguration::migrate_legacy_digit_storage);
        if let Some(storage) = rewritten {
            obj.insert(field.to_string(), serde_json::Value::String(storage));
            migrated = true;
        }
    }
    migrated
}

/// Derive a friendly default name from a base URL host, e.g.
/// `https://api.deepseek.com/v1` -> `api.deepseek.com`.
fn custom_endpoint_name_from_base_url(base_url: &str) -> String {
    let trimmed = base_url.trim();
    let without_scheme = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed);
    let host = without_scheme.split(['/', ':']).next().unwrap_or("").trim();
    if host.is_empty() {
        "Custom".to_string()
    } else {
        host.to_string()
    }
}

fn normalize_text_injection_override_mode(mode: &str) -> String {
    match mode.trim() {
        "typing" => "typing".to_string(),
        _ => "pasteboard".to_string(),
    }
}

fn normalize_text_injection_override_match_kind(match_kind: &str) -> String {
    match match_kind.trim() {
        "bundle_id" => "bundle_id".to_string(),
        "executable_path" => "executable_path".to_string(),
        APP_USER_MODEL_ID_MATCH => APP_USER_MODEL_ID_MATCH.to_string(),
        _ => "process_name".to_string(),
    }
}

pub fn normalize_text_injection_overrides(settings: &mut AppSettings) {
    let mut normalized = Vec::with_capacity(settings.text_injection_overrides.len());
    let mut seen = HashSet::new();

    for mut override_item in settings.text_injection_overrides.iter().rev().cloned() {
        override_item.platform = override_item.platform.trim().to_ascii_lowercase();
        override_item.match_kind =
            normalize_text_injection_override_match_kind(&override_item.match_kind);
        override_item.match_value = override_item.match_value.trim().to_ascii_lowercase();
        override_item.app_name = override_item.app_name.trim().to_string();
        override_item.mode = normalize_text_injection_override_mode(&override_item.mode);

        if override_item.platform.is_empty() || override_item.match_value.is_empty() {
            continue;
        }

        if override_item.app_name.is_empty() {
            override_item.app_name = override_item.match_value.clone();
        }

        let dedupe_key = format!(
            "{}::{}::{}",
            override_item.platform, override_item.match_kind, override_item.match_value
        );
        if seen.insert(dedupe_key) {
            normalized.push(override_item);
        }
    }

    normalized.reverse();
    settings.text_injection_overrides = normalized;
}

pub fn normalize_elevenlabs_settings(settings: &mut AppSettings) {
    let recognition_mode = match settings.elevenlabs_recognition_mode.as_str() {
        "batch" => "batch",
        _ => "realtime",
    };
    settings.elevenlabs_recognition_mode = recognition_mode.to_string();

    let refine_mode = match settings.elevenlabs_post_recording_refine.as_str() {
        "batch_refine" => "batch_refine",
        _ => "off",
    };
    settings.elevenlabs_post_recording_refine = if recognition_mode == "batch" {
        "off".to_string()
    } else {
        refine_mode.to_string()
    };
}

pub fn normalize_llm_settings(settings: &mut AppSettings) {
    for endpoint in &mut settings.llm_custom_endpoints {
        let mode = LLMApiMode::from_str(&endpoint.api_mode).as_str();
        if endpoint.api_mode != mode {
            endpoint.api_mode = mode.to_owned();
        }
    }

    // Ensure the active endpoint id points to an existing endpoint; otherwise fall
    // back to the first one (or empty when there are none).
    let active_valid = settings
        .llm_custom_endpoints
        .iter()
        .any(|endpoint| endpoint.id == settings.llm_active_custom_endpoint_id);
    if !active_valid {
        settings.llm_active_custom_endpoint_id = settings
            .llm_custom_endpoints
            .first()
            .map(|endpoint| endpoint.id.clone())
            .unwrap_or_default();
    }
}

pub fn normalize_qwen_settings(settings: &mut AppSettings) {
    let recognition_mode = match settings.qwen_asr_recognition_mode.as_str() {
        "batch" => "batch",
        _ => "realtime",
    };
    settings.qwen_asr_recognition_mode = recognition_mode.to_string();

    if recognition_mode == "batch" {
        settings.qwen_asr_post_recording_refine = false;
    }

    settings.qwen_asr_hotword_weight = match settings.qwen_asr_hotword_weight {
        1..=5 | 50 => settings.qwen_asr_hotword_weight,
        _ => 4,
    };
    settings.qwen_asr_max_sentence_silence_ms =
        settings.qwen_asr_max_sentence_silence_ms.clamp(200, 6000);
    settings.qwen_asr_workspace_id = settings.qwen_asr_workspace_id.trim().to_string();
}

#[cfg(test)]
mod tests;
