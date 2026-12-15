//! Settings-related commands

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, State};
use tokio::time::timeout;

use crate::foreground_app::RecentTargetApp;
use crate::llm::{LLMApiMode, LLMProviderType};
use crate::tts::llm_stage;
use crate::services::{
    asr_debug_service::{AsrDebugService, SonioxDebugHarnessStatus, SonioxMockScenario},
    llm_service::build_llm_config_from_settings,
};
use crate::session::SessionController;

/// Application settings
pub use voicex_core::settings::*;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AsrProviderProbeResult {
    pub provider: String,
    pub ok: bool,
    pub recognition_time_ms: Option<u64>,
    pub recognition_result: String,
    pub error_message: Option<String>,
}

pub use crate::llm::provider_test::LlmProviderProbeResult;

/// The reasoning fields the LLM page's current selection puts on the wire.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmReasoningPreview {
    /// Compact JSON of the fields; empty when nothing is sent.
    pub fields: String,
    pub source: crate::llm::reasoning::ReasoningSource,
    /// Explicit reasoning levels supported by the active `(provider, model)`
    /// pair (`"none"`, `"minimal"`, `"low"`, `"medium"`, `"high"`).
    pub supported_efforts: Vec<&'static str>,
}

use crate::asr::file_stream::{
    PROBE_AUDIO as PROVIDER_PROBE_AUDIO_BYTES, PROBE_TIMEOUT_SECS as PROVIDER_PROBE_TIMEOUT_SECS,
};

fn probe_provider_name(provider: &crate::asr::AsrProviderType) -> &'static str {
    match provider {
        crate::asr::AsrProviderType::Volcengine => "Volcengine Doubao",
        crate::asr::AsrProviderType::Google => "Google Cloud Speech-to-Text V2",
        crate::asr::AsrProviderType::FunAsr => "Fun-ASR Realtime",
        crate::asr::AsrProviderType::Qwen => "Qwen Realtime ASR",
        crate::asr::AsrProviderType::Gemini => "Gemini Audio Transcription",
        crate::asr::AsrProviderType::GeminiLive => "Gemini Live Realtime",
        crate::asr::AsrProviderType::Cohere => "Cohere Audio Transcription",
        crate::asr::AsrProviderType::OpenAI => "OpenAI Audio Transcription",
        crate::asr::AsrProviderType::ElevenLabs => "ElevenLabs Speech to Text",
        crate::asr::AsrProviderType::Soniox => "Soniox Real-Time STT",
        crate::asr::AsrProviderType::StepAudio
        | crate::asr::AsrProviderType::Baidu
        | crate::asr::AsrProviderType::Tencent => provider.display_name(),
        crate::asr::AsrProviderType::Mimo => "Xiaomi MiMo ASR",
        crate::asr::AsrProviderType::DeepSeek => "DeepSeek ASR",
        crate::asr::AsrProviderType::Coli => "Local Offline ASR (coli)",
        crate::asr::AsrProviderType::QwenLocal => "Local Offline ASR (Qwen3-ASR)",
        crate::asr::AsrProviderType::TranscribeLocal => "Local Offline ASR (transcribe.cpp)",
    }
}

use crate::llm::provider_test::duration_ms;
#[cfg(test)]
use crate::llm::provider_test::generation_rate;

pub use crate::llm::dictation::active_custom_endpoint;

pub use crate::llm::dictation::apply_llm_provider_selection;

fn write_provider_probe_audio() -> Result<PathBuf, String> {
    let path = std::env::temp_dir().join(format!(
        "voicex-provider-probe-{}.ogg",
        uuid::Uuid::new_v4()
    ));
    std::fs::write(&path, PROVIDER_PROBE_AUDIO_BYTES)
        .map_err(|err| format!("Failed to prepare provider probe audio: {}", err))?;
    Ok(path)
}

async fn probe_current_provider_impl(
    config: crate::asr::AsrConfig,
) -> Result<AsrProviderProbeResult, String> {
    let provider = config.provider_type.clone();
    let provider_name = probe_provider_name(&provider).to_string();
    let mut config = config;

    if !config.is_valid() {
        return Ok(AsrProviderProbeResult {
            provider: provider_name,
            ok: false,
            recognition_time_ms: None,
            recognition_result: String::new(),
            error_message: Some(
                "Current provider configuration is incomplete or invalid.".to_string(),
            ),
        });
    }

    let audio_path = write_provider_probe_audio()?;
    let started_at = Instant::now();
    let cancel = tokio_util::sync::CancellationToken::new();

    let probe = timeout(
        Duration::from_secs(PROVIDER_PROBE_TIMEOUT_SECS),
        crate::commands::retranscribe::transcribe_with_config(&audio_path, &mut config, cancel),
    )
    .await;

    let _ = std::fs::remove_file(&audio_path);
    let recognition_time_ms = Some(duration_ms(started_at.elapsed()));

    let result = match probe {
        Ok(Ok(text)) => {
            let trimmed = text.trim().to_string();
            if trimmed.is_empty() {
                AsrProviderProbeResult {
                    provider: provider_name,
                    ok: false,
                    recognition_time_ms,
                    recognition_result: String::new(),
                    error_message: Some(
                        "The provider returned an empty transcription result.".to_string(),
                    ),
                }
            } else {
                AsrProviderProbeResult {
                    provider: provider_name,
                    ok: true,
                    recognition_time_ms,
                    recognition_result: trimmed,
                    error_message: None,
                }
            }
        }
        Ok(Err(err)) => AsrProviderProbeResult {
            provider: provider_name,
            ok: false,
            recognition_time_ms,
            recognition_result: String::new(),
            error_message: Some(err),
        },
        Err(_) => AsrProviderProbeResult {
            provider: provider_name,
            ok: false,
            recognition_time_ms,
            recognition_result: String::new(),
            error_message: Some(format!(
                "Provider test timed out after {} seconds.",
                PROVIDER_PROBE_TIMEOUT_SECS
            )),
        },
    };

    Ok(result)
}

/// Get current settings
#[tauri::command]
pub fn get_settings() -> Result<AppSettings, String> {
    crate::storage::get_settings().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_recent_target_apps() -> Result<Vec<RecentTargetApp>, String> {
    crate::storage::get_recent_target_apps().map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_app_icons(
    requests: Vec<crate::app_icons::AppIconLookupRequest>,
) -> Result<std::collections::HashMap<String, String>, String> {
    tokio::task::spawn_blocking(move || crate::app_icons::resolve_app_icons(&requests))
        .await
        .map_err(|e| format!("Failed to resolve app icons: {e}"))?
}

#[tauri::command]
pub fn get_resolved_ui_locale(preferred: Option<String>) -> Result<String, String> {
    let requested_language = if let Some(preferred) = preferred {
        preferred
    } else {
        crate::storage::get_settings()
            .map(|settings| settings.ui_language)
            .map_err(|e| e.to_string())?
    };

    Ok(crate::ui_locale::resolve_ui_locale(&requested_language))
}

/// Save settings
#[tauri::command]
pub fn save_settings(
    mut settings: AppSettings,
    knowledge_base: Option<crate::sync_v2::knowledge::KnowledgeFields>,
    sync_v2: State<'_, crate::sync_v2::engine::SyncV2Service>,
    app: AppHandle,
    session: State<'_, SessionController>,
    debug: State<'_, AsrDebugService>,
) -> Result<crate::sync_v2::knowledge::KnowledgeFields, String> {
    let current_settings = crate::storage::get_settings().map_err(|e| e.to_string())?;
    if settings.azure_tts_region != current_settings.azure_tts_region {
        crate::tts::azure::checked_region(&settings.azure_tts_region)?;
    }
    let limits = llm_stage::reading_limits();
    if !limits.accepts(settings.tts_read_max_chars)
        || !limits.accepts(settings.tts_translate_max_chars)
        || !limits.accepts(settings.tts_summary_max_chars)
    {
        return Err("Reading length must use one of the available character limits".to_string());
    }
    settings.ui_language = crate::ui_locale::normalize_ui_language(&settings.ui_language);
    normalize_qwen_settings(&mut settings);
    normalize_elevenlabs_settings(&mut settings);
    normalize_llm_settings(&mut settings);
    normalize_text_injection_overrides(&mut settings);

    let ui_language_changed = settings.ui_language != current_settings.ui_language;
    let tray_menu_changed = ui_language_changed
        || settings.tts_enabled != current_settings.tts_enabled
        || settings.tts_translate_enabled != current_settings.tts_translate_enabled
        || settings.tts_summary_enabled != current_settings.tts_summary_enabled;
    let base = knowledge_base
        .unwrap_or_else(|| crate::sync_v2::knowledge::KnowledgeFields::from(&current_settings));
    settings = crate::storage::save_settings_from_base(&settings, Some(base))
        .map_err(|e| e.to_string())?;
    sync_v2.notify_local_change();

    if settings.hud_transparent != current_settings.hud_transparent {
        crate::hud::apply_hud_appearance(&app, settings.hud_transparent);
    }

    if !settings.enable_diagnostics {
        debug.clear_soniox_debug_overrides_now()?;
    }

    #[cfg(desktop)]
    if tray_menu_changed {
        if let Err(err) = crate::tray::apply_menu(&app, &settings) {
            log::warn!("Failed to rebuild the tray menu after a settings change: {}", err);
        }
    }

    if ui_language_changed {
        let resolved_locale = crate::ui_locale::resolve_ui_locale(&settings.ui_language);

        if let Err(err) = app.emit(
            "ui:locale-changed",
            serde_json::json!({
                "uiLanguage": settings.ui_language.clone(),
                "locale": resolved_locale,
            }),
        ) {
            log::warn!("Failed to emit ui locale change event: {}", err);
        }
    }

    session.apply_settings(&settings);

    Ok(crate::sync_v2::knowledge::KnowledgeFields::from(&settings))
}

pub(crate) fn knowledge_changed(app: &AppHandle) {
    use tauri::Manager;
    if let Ok(settings) = crate::storage::get_settings_cached() {
        if let Some(session) = app.try_state::<SessionController>() {
            session.apply_settings(&settings);
        }
        let _ = app.emit(
            "sync_v2:knowledge",
            crate::sync_v2::knowledge::KnowledgeFields::from(settings.as_ref()),
        );
    }
}

#[cfg(test)]
use crate::llm::catalog::{
    is_openai_text_model_alias, list_gemini_models, list_qwen_models, qwen_catalog_url,
};

#[tauri::command]
pub async fn list_llm_models(
    provider: LLMProviderType,
    api_mode: LLMApiMode,
    base_url: String,
    api_key: String,
) -> Result<Vec<String>, String> {
    crate::llm::catalog::list_llm_models(provider, api_mode, base_url, api_key).await
}

#[tauri::command]
pub fn get_llm_model_cache() -> Result<Option<String>, String> {
    crate::storage::get_llm_model_cache().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn save_llm_model_cache(json: String) -> Result<(), String> {
    crate::storage::save_llm_model_cache(&json).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn probe_local_asr(
    command_path: Option<String>,
    sensevoice_model_path: Option<String>,
) -> Result<crate::asr::ColiAsrStatus, String> {
    Ok(crate::asr::probe_coli_status(
        command_path.as_deref(),
        sensevoice_model_path.as_deref(),
    ))
}

#[tauri::command]
pub async fn probe_current_asr_provider() -> Result<AsrProviderProbeResult, String> {
    let settings = crate::storage::get_settings().map_err(|err| err.to_string())?;
    let config = crate::asr::AsrConfig::from(&settings);
    probe_current_provider_impl(config).await
}

#[tauri::command]
pub async fn probe_current_llm_provider() -> Result<LlmProviderProbeResult, String> {
    let settings = crate::storage::get_settings().map_err(|err| err.to_string())?;
    let config = build_llm_config_from_settings(&settings);
    crate::llm::provider_test::probe_provider(config).await
}

/// Takes the page's settings rather than the saved ones, so the preview follows
/// the fields as they are edited.
#[tauri::command]
pub fn preview_llm_reasoning(settings: AppSettings) -> LlmReasoningPreview {
    let config = build_llm_config_from_settings(&settings);
    let plan = crate::llm::reasoning::plan(&config);
    let supported_efforts = crate::llm::reasoning::supported_efforts(&config);
    LlmReasoningPreview {
        fields: if plan.fields.is_empty() {
            String::new()
        } else {
            serde_json::Value::Object(plan.fields).to_string()
        },
        source: plan.source,
        supported_efforts,
    }
}

#[tauri::command]
pub fn load_provider_probe_audio() -> Result<Vec<u8>, String> {
    Ok(PROVIDER_PROBE_AUDIO_BYTES.to_vec())
}

#[tauri::command]
pub fn get_soniox_debug_harness_status(
    debug: State<'_, AsrDebugService>,
) -> Result<SonioxDebugHarnessStatus, String> {
    Ok(debug.status())
}

#[tauri::command]
pub async fn start_soniox_debug_mock_server(
    scenario: String,
    debug: State<'_, AsrDebugService>,
) -> Result<SonioxDebugHarnessStatus, String> {
    let scenario = SonioxMockScenario::from_str(&scenario)
        .ok_or_else(|| format!("Unsupported Soniox mock scenario: {}", scenario))?;
    debug.start_soniox_mock_server(scenario).await
}

#[tauri::command]
pub async fn stop_soniox_debug_mock_server(
    debug: State<'_, AsrDebugService>,
) -> Result<SonioxDebugHarnessStatus, String> {
    debug.stop_mock_server().await
}

#[tauri::command]
pub fn set_soniox_debug_fault_mode(
    fault_mode: Option<String>,
    debug: State<'_, AsrDebugService>,
) -> Result<SonioxDebugHarnessStatus, String> {
    debug.set_soniox_fault_mode(fault_mode)?;
    Ok(debug.status())
}

#[tauri::command]
pub async fn clear_soniox_debug_overrides(
    debug: State<'_, AsrDebugService>,
) -> Result<SonioxDebugHarnessStatus, String> {
    debug.clear_soniox_debug_overrides().await
}

#[cfg(test)]
mod tests {
    use super::{is_openai_text_model_alias, preview_llm_reasoning, AppSettings};
    use crate::services::llm_service::build_llm_config_from_settings;

    #[test]
    fn openai_and_gemini_live_defaults_are_shared_and_legacy_fields_still_load() {
        let legacy: AppSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.llm_openai_model, crate::llm::default_openai_model());
        assert_eq!(
            legacy.gemini_live_model,
            crate::asr::models::default_model("geminiLive")
        );
        assert_eq!(
            crate::asr::AsrConfig::default().gemini_live_model,
            legacy.gemini_live_model
        );
        let config = build_llm_config_from_settings(&AppSettings {
            llm_provider_type: "openai".into(),
            ..legacy
        });
        assert_eq!(config.model_name, crate::llm::default_openai_model());
    }

    #[test]
    fn openai_model_picker_suggests_stable_text_aliases() {
        for id in ["gpt-6.1-terra", "gpt-6-luna", "gpt-5.4-mini", "gpt-4o", "o4-mini"] {
            assert!(is_openai_text_model_alias(id), "{id}");
        }
        for id in [
            "gpt-6.1-terra-2026-10-01",
            "gpt-5.5-pro",
            "gpt-5.3-codex",
            "gpt-4o-mini-transcribe",
            "gpt-realtime-2",
            "gpt-image-2",
            "text-embedding-3-small",
            "ft:gpt-4o-mini:team",
        ] {
            assert!(!is_openai_text_model_alias(id), "{id}");
        }
    }

    #[test]
    fn volcengine_defaults_agree_for_fresh_and_legacy_settings() {
        let expected = crate::llm::default_volcengine_model();
        assert_eq!(AppSettings::default().llm_volcengine_model, expected);
        assert_eq!(crate::llm::LLMConfig::default().model_name, expected);
        let legacy: AppSettings =
            serde_json::from_str(r#"{"llmProviderType":"volcengine"}"#).unwrap();
        assert_eq!(legacy.llm_volcengine_model, expected);
    }

    #[test]
    fn legacy_settings_gain_edge_defaults_and_round_trip_hz_pitch() {
        let mut settings: AppSettings = serde_json::from_str(r#"{"ttsProviderType":"azure","azureTtsVoice":"existing-voice"}"#).unwrap();
        assert_eq!(settings.azure_tts_voice, "existing-voice");
        assert_eq!(settings.edge_tts_voice, crate::tts::edge::default_voice());
        assert_eq!(settings.edge_tts_rate, 0.5);
        assert_eq!(settings.edge_tts_pitch_hz, 0);
        settings.edge_tts_pitch_hz = -25;
        let json = serde_json::to_value(&settings).unwrap();
        assert_eq!(json["edgeTtsPitchHz"], -25);
        assert_eq!(serde_json::from_value::<AppSettings>(json).unwrap().edge_tts_pitch_hz, -25);
    }

    #[test]
    fn reading_settings_survive_the_persistence_round_trip() {
        // Settings persist as one JSON blob that is re-serialized through this
        // struct on every save, so a field the struct does not know about is
        // dropped on the next write. Pins the reading settings to the blob and
        // to the camelCase names the frontend store reads.
        let mut settings = AppSettings::default();
        settings.tts_enabled = false;
        settings.tts_hotkey_config = Some("83|2304|0".to_string());
        settings.tts_clipboard_fallback = false;
        settings.system_tts_voice_id = "com.apple.voice.compact.zh-CN.Tingting".to_string();
        settings.system_tts_rate = 0.75;
        settings.system_tts_pitch = 1.4;
        settings.volc_tts_speaker = "zh_male_liufei_uranus_bigtts".to_string();
        settings.volc_tts_rate = 0.3;
        settings.aliyun_tts_model = crate::tts::aliyun::MODEL_COSYVOICE.to_string();
        settings.aliyun_tts_voice_cosy_voice = "longhuhu_v3".to_string();
        settings.aliyun_tts_voice_qwen_audio31 = "xieshurou_v3.1".to_string();
        settings.aliyun_tts_voice_cosy_voice_v35 =
            "cosyvoice-v3.5-flash-vd-test".to_string();

        let json = serde_json::to_string(&settings).unwrap();
        let blob: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(blob["ttsEnabled"], false);
        assert_eq!(blob["ttsHotkeyConfig"], "83|2304|0");
        assert_eq!(blob["ttsClipboardFallback"], false);
        assert_eq!(
            blob["systemTtsVoiceId"],
            "com.apple.voice.compact.zh-CN.Tingting"
        );
        assert_eq!(blob["volcTtsSpeaker"], "zh_male_liufei_uranus_bigtts");
        assert_eq!(blob["aliyunTtsModel"], "cosyvoice-v3-flash");
        assert_eq!(blob["aliyunTtsVoiceCosyVoice"], "longhuhu_v3");
        assert_eq!(blob["aliyunTtsVoiceQwenAudio31"], "xieshurou_v3.1");
        assert_eq!(blob["aliyunTtsVoiceCosyVoiceV35"], "cosyvoice-v3.5-flash-vd-test");
        assert!(
            blob.get("aliyunTtsVoiceCosyvoice").is_none(),
            "serde camelCase of `cosyvoice` as one word is Cosyvoice, which the frontend never writes"
        );
        assert!(
            blob.get("aliyunTtsVoiceCosyvoiceV35").is_none(),
            "v35 must keep Voice capitalised the same way as the v3 field"
        );

        let restored: AppSettings = serde_json::from_str(&json).unwrap();
        assert!(!restored.tts_enabled);
        assert_eq!(restored.system_tts_rate, 0.75);
        assert_eq!(restored.system_tts_pitch, 1.4);
        assert_eq!(
            restored.volc_tts_rate, 0.3,
            "each provider keeps its own rate"
        );
        assert_eq!(restored.tts_hotkey_config.as_deref(), Some("83|2304|0"));
        assert_eq!(restored.aliyun_tts_voice_cosy_voice, "longhuhu_v3");
        assert_eq!(
            restored.aliyun_tts_voice_cosy_voice_v35,
            "cosyvoice-v3.5-flash-vd-test"
        );
    }

    #[test]
    fn a_blob_saved_before_the_reading_settings_existed_still_loads() {
        // Upgrading users have no tts* keys in their stored blob. It has to
        // read back as the defaults rather than failing the whole load, which
        // would take every other setting down with it.
        let legacy = r#"{"uiLanguage": "zh-CN", "holdThresholdMs": 900}"#;
        let settings: AppSettings = serde_json::from_str(legacy).unwrap();

        assert_eq!(settings.hold_threshold_ms, 900, "existing values survive");
        assert!(settings.tts_enabled);
        assert!(
            settings.aliyun_tts_voice_cosy_voice_v35.is_empty(),
            "designed-voice ids are per account; the shipped default must be empty"
        );
        assert_eq!(
            settings.aliyun_tts_instruction,
            crate::tts::aliyun::DEFAULT_INSTRUCTION,
            "an upgraded install reads with the shipped style instruction"
        );
        assert_eq!(settings.system_tts_rate, 0.5, "0.5 is the engine's 1x mark");
        assert_eq!(settings.system_tts_pitch, 1.0);
        assert_eq!(settings.volc_tts_rate, 0.5);
        assert!(settings.tts_clipboard_fallback);
        assert!(
            !settings.hud_transparent,
            "legacy blobs default to an opaque HUD"
        );
        assert!(
            !settings.mute_output_while_recording,
            "the output is only muted once the user opts in"
        );
        assert!(
            settings.tts_hotkey_config.is_none(),
            "no stored binding means the built-in default"
        );
    }

    #[test]
    fn a_blob_saved_before_translate_read_existed_gets_its_defaults() {
        // Doc §8: translate on, target English, source auto, LLM follows the
        // LLM page, history on, clipboard off, preprocessing off, captions on.
        let legacy = r#"{"uiLanguage": "zh-CN", "ttsEnabled": false}"#;
        let settings: AppSettings = serde_json::from_str(legacy).unwrap();

        assert!(!settings.tts_enabled, "existing values survive");
        assert!(settings.tts_translate_enabled);
        assert!(!settings.tts_summary_enabled);
        assert_eq!(settings.tts_summary_max_chars, 32_000);
        assert!(settings.tts_summary_hotkey_config.is_none());
        assert!(settings.tts_summary_prompt_template.is_none());
        assert_eq!(settings.tts_summary_detail, crate::tts::summary::Detail::Standard);
        assert!(settings.tts_translate_hotkey_config.is_none());
        assert_eq!(settings.tts_translate_source_language, "auto");
        assert_eq!(settings.tts_translate_target_language, "en");
        assert_eq!(
            settings.tts_translate_prompt_template,
            crate::tts::llm_stage::DEFAULT_TRANSLATE_PROMPT_ZH
        );
        assert!(settings.tts_translate_voice_overrides.is_empty());
        assert!(!settings.tts_translate_copy_to_clipboard);
        assert!(settings.tts_translate_save_history);
        assert_eq!(settings.tts_llm_provider_key, "follow");
        assert!(!settings.tts_preprocess_enabled);
        assert_eq!(
            settings.tts_preprocess_prompt_template,
            crate::tts::llm_stage::DEFAULT_PREPROCESS_PROMPT_ZH
        );
        assert!(settings.tts_captions_enabled);
    }

    #[test]
    fn the_reasoning_preview_follows_the_selected_provider() {
        let mut settings = AppSettings::default();
        let volc = preview_llm_reasoning(settings.clone());
        assert_eq!(volc.fields, r#"{"thinking":{"type":"disabled"}}"#);
        assert_eq!(volc.source, crate::llm::reasoning::ReasoningSource::Lowest);
        assert_eq!(volc.supported_efforts, vec!["low", "medium", "high"]);

        settings.llm_provider_type = "openai".to_string();
        let current = preview_llm_reasoning(settings.clone());
        assert_eq!(current.fields, r#"{"reasoning_effort":"none"}"#);
        assert_eq!(current.source, crate::llm::reasoning::ReasoningSource::Lowest);
        assert_eq!(
            current.supported_efforts,
            vec!["none", "low", "medium", "high"]
        );
        settings.llm_openai_model = "gpt-4o-mini".to_string();
        let plain = preview_llm_reasoning(settings.clone());
        assert_eq!(plain.fields, "");
        assert_eq!(plain.source, crate::llm::reasoning::ReasoningSource::NotNeeded);
        assert!(plain.supported_efforts.is_empty());

        settings.llm_provider_type = "gemini".to_string();
        settings.llm_gemini_model = "gemini-3.8-flash".to_string();
        settings.llm_gemini_reasoning_effort = Some("high".to_string());
        let gem = preview_llm_reasoning(settings.clone());
        assert_eq!(gem.fields, r#"{"thinkingConfig":{"thinkingLevel":"HIGH"}}"#);
        assert_eq!(gem.source, crate::llm::reasoning::ReasoningSource::Chosen);
        assert_eq!(gem.supported_efforts, vec!["low", "medium", "high"]);

        settings.llm_gemini_model = "gemini-4-hydrogen".to_string();
        settings.llm_gemini_reasoning_effort = None;
        let hydrogen = preview_llm_reasoning(settings);
        assert_eq!(hydrogen.fields, r#"{"thinkingConfig":{"thinkingLevel":"LOW"}}"#);
        assert_eq!(hydrogen.source, crate::llm::reasoning::ReasoningSource::Lowest);
        assert_eq!(
            hydrogen.supported_efforts,
            vec!["low", "medium", "high", "xhigh"]
        );
    }

    #[test]
    fn non_official_gemini_base_url_migrates_into_custom_gemini_endpoint_once() {
        let mut value = serde_json::json!({
            "llmProviderType": "gemini",
            "llmGeminiBaseUrl": "https://gemini-proxy.example.com/v1beta",
            "llmGeminiApiKey": "proxy-key",
            "llmGeminiModel": "gemini-2.5-flash",
            "llmGeminiReasoningEffort": "low"
        });
        assert!(super::migrate_non_official_gemini_endpoint(&mut value));
        assert_eq!(value["llmProviderType"], "custom");
        assert_eq!(
            value["llmGeminiBaseUrl"],
            crate::llm::default_gemini_base_url()
        );
        assert_eq!(value["llmGeminiApiKey"], "");
        let endpoints = value["llmCustomEndpoints"].as_array().unwrap();
        assert_eq!(endpoints.len(), 1);
        assert_eq!(endpoints[0]["apiMode"], "gemini");
        assert_eq!(endpoints[0]["baseUrl"], "https://gemini-proxy.example.com/v1beta");
        assert_eq!(endpoints[0]["apiKey"], "proxy-key");
        assert_eq!(endpoints[0]["model"], "gemini-2.5-flash");
        assert_eq!(endpoints[0]["reasoningEffort"], "low");
        assert_eq!(value["llmActiveCustomEndpointId"], endpoints[0]["id"]);

        // Second run is a no-op.
        assert!(!super::migrate_non_official_gemini_endpoint(&mut value));

        let mut settings: AppSettings = serde_json::from_value(value).unwrap();
        assert!(build_llm_config_from_settings(&settings).is_gemini_protocol());
        settings.ui_theme = "dark".into();
        super::normalize_llm_settings(&mut settings);
        let config = build_llm_config_from_settings(&settings);
        assert!(config.is_gemini_protocol());
        assert_eq!(config.base_url, "https://gemini-proxy.example.com/v1beta");
        assert_eq!(config.model_name, "gemini-2.5-flash");
    }

    #[test]
    fn non_official_gemini_and_other_custom_modes_survive_repeated_saves() {
        use crate::llm::LLMApiMode;
        use crate::services::llm_service::build_llm_config_for_key;
        use crate::storage::{read_settings_for_update, write_settings_in};

        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE user_config (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
            .unwrap();
        let mut settings: AppSettings = serde_json::from_value(serde_json::json!({
            "llmProviderType": "custom",
            "llmActiveCustomEndpointId": "responses",
            "llmCustomEndpoints": [
                {"id":"chat", "name":"Chat", "apiMode":"chat_completions",
                 "baseUrl":"https://chat.test", "apiKey":"a", "model":"one"},
                {"id":"gem", "name":"Relay", "apiMode":"gemini",
                 "baseUrl":"https://relay.test", "apiKey":"b", "model":"two",
                 "reasoningEffort":"low", "extraBody":"{\"temperature\":0}"},
                {"id":"responses", "name":"Responses", "apiMode":"responses",
                 "baseUrl":"https://responses.test", "apiKey":"c", "model":"three"}
            ]
        }))
        .unwrap();
        let original = serde_json::to_value(&settings.llm_custom_endpoints).unwrap();
        for (active, mode) in [
            ("responses", LLMApiMode::Responses),
            ("gem", LLMApiMode::Gemini),
            ("chat", LLMApiMode::ChatCompletions),
        ] {
            settings.llm_active_custom_endpoint_id = active.into();
            settings.enable_diagnostics = !settings.enable_diagnostics;
            super::normalize_llm_settings(&mut settings);
            write_settings_in(&conn, &settings).unwrap();
            settings = read_settings_for_update(&conn).unwrap();
            assert_eq!(settings.llm_active_custom_endpoint_id, active);
            assert_eq!(build_llm_config_from_settings(&settings).api_mode, mode);
            assert!(build_llm_config_for_key(&settings, "custom:gem").is_gemini_protocol());
            assert_eq!(
                serde_json::to_value(&settings.llm_custom_endpoints).unwrap(),
                original
            );
        }
    }

    #[tokio::test]
    async fn list_gemini_models_paginates_and_normalizes_custom_relay_entries() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            for page in 0..2 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                assert!(req.to_ascii_lowercase().contains("x-goog-api-key: test-gem-key"));
                let body = if page == 0 {
                    assert!(req.contains("GET /v1beta/models?"));
                    serde_json::json!({
                        "models": [
                            { "name": "models/gemini-2.5-flash", "supportedGenerationMethods": ["generateContent"] },
                            { "name": "models/text-embedding-004", "supportedGenerationMethods": ["embedContent"] }
                        ],
                        "nextPageToken": "page-2"
                    })
                } else {
                    assert!(req.contains("pageToken=page-2"));
                    serde_json::json!({
                        "models": [
                            { "name": "models/custom-gemini-alias", "supportedGenerationMethods": ["generateContent"] },
                            { "name": "models/gemini-2.5-flash", "supportedGenerationMethods": ["generateContent"] }
                        ]
                    })
                }
                .to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        });

        let models = super::list_gemini_models(
            Some(format!("http://{addr}")),
            " test-gem-key ".to_string(),
        )
        .await
        .unwrap();
        server.await.unwrap();

        assert_eq!(models, vec!["custom-gemini-alias", "gemini-2.5-flash"]);
    }

    #[test]
    fn coli_model_settings_default_and_roundtrip() {
        let mut settings: AppSettings =
            serde_json::from_str(r#"{"asrProviderType":"coli"}"#).unwrap();
        assert!(settings.coli_sensevoice_model_path.is_empty());
        assert_eq!(settings.coli_language, "auto");
        settings.coli_sensevoice_model_path = r"C:\ASR Models\SenseVoice".into();
        settings.coli_language = "yue".into();
        let saved = serde_json::to_value(&settings).unwrap();
        assert_eq!(
            saved["coliSensevoiceModelPath"],
            settings.coli_sensevoice_model_path
        );
        assert_eq!(saved["coliLanguage"], "yue");
        let loaded: AppSettings = serde_json::from_value(saved).unwrap();
        let config = crate::asr::AsrConfig::from(&loaded);
        assert_eq!(
            config.coli_sensevoice_model_path,
            settings.coli_sensevoice_model_path
        );
        assert_eq!(config.coli_language, "yue");
    }

    #[test]
    fn settings_blob_without_qwen_local_fields_still_loads() {
        // Existing installs have an app_settings blob predating this provider;
        // serde(default) must fill the new keys rather than fail the whole load.
        let legacy = r#"{"asrProviderType":"volcengine","coliCommandPath":"/opt/coli"}"#;
        let settings: AppSettings = serde_json::from_str(legacy).expect("legacy blob must load");

        assert_eq!(settings.coli_command_path, "/opt/coli");
        assert_eq!(settings.qwen_local_model, crate::asr::managed_models::default_model());
        // Language must default to Chinese, not blank: blank means auto-detect,
        // which makes the model drift into English mid-utterance.
        assert_eq!(settings.qwen_local_language, "Chinese");
        assert!(settings.qwen_local_use_dictionary);
    }

    #[test]
    fn old_external_qwen_paths_are_discarded() {
        let old = serde_json::json!({
            "asrProviderType": "qwen-local",
            "qwenLocalCommandPath": "/old/bin/qwen-asr",
            "qwenLocalModelDir": "/old/models/qwen3-asr-1.7b"
        });
        let settings: AppSettings = serde_json::from_value(old).unwrap();
        assert_eq!(settings.qwen_local_model, crate::asr::managed_models::default_model());
        let saved = serde_json::to_value(settings).unwrap();
        assert!(saved.get("qwenLocalCommandPath").is_none());
        assert!(saved.get("qwenLocalModelDir").is_none());
    }
    #[test]
    fn generation_rate_uses_the_full_elapsed_duration() {
        use std::time::Duration;

        let elapsed = Duration::from_micros(800);
        assert_eq!(super::generation_rate(Some(2), elapsed), Some(2500.0));
        assert_eq!(super::generation_rate(Some(2), Duration::ZERO), None);
        assert_eq!(super::generation_rate(Some(0), elapsed), None);
        assert_eq!(super::generation_rate(None, elapsed), None);
    }

    async fn serve_model_list_pages(
        pages: Vec<serde_json::Value>,
    ) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            for page in pages {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut buf = [0u8; 4096];
                    let size = stream.read(&mut buf).await.unwrap();
                    assert!(size > 0, "request closed before the end of headers");
                    request.extend_from_slice(&buf[..size]);
                }
                requests.push(String::from_utf8(request).unwrap());
                let body = page.to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
            requests
        });
        (base_url, server)
    }

    #[tokio::test]
    async fn model_lists_report_provider_errors_without_echoing_credentials() {
        let key = "fixture-api-key";
        let response = serde_json::json!({
            "error": { "code": 401, "message": format!("Invalid API key {key}") },
        });
        let (base_url, server) = serve_model_list_pages(vec![response.clone()]).await;
        let err = super::list_llm_models(
            super::LLMProviderType::Openai,
            super::LLMApiMode::ChatCompletions,
            base_url,
            key.into(),
        )
        .await
        .unwrap_err();
        server.await.unwrap();
        assert_eq!(err, "OpenAI models request rejected (provider status 401)");

        let (base_url, server) = serve_model_list_pages(vec![response]).await;
        let err = super::list_gemini_models(Some(base_url), key.into())
            .await
            .unwrap_err();
        server.await.unwrap();
        assert_eq!(err, "Gemini models request rejected (provider status 401)");
    }

    #[tokio::test]
    async fn qwen_catalog_paginates_using_model_ids() {
        let base = reqwest::Url::parse(
            "https://workspace.cn-beijing.maas.aliyuncs.com/compatible-mode/v1/",
        )
        .unwrap();
        assert_eq!(
            super::qwen_catalog_url(&base).unwrap().path(),
            "/api/v1/models"
        );
        let plan = reqwest::Url::parse("https://coding-intl.dashscope.aliyuncs.com/v1").unwrap();
        assert!(super::qwen_catalog_url(&plan).is_none());

        let (base_url, server) = serve_model_list_pages(vec![
            serde_json::json!({"success": true, "output": {"total": 2, "page_no": 1, "page_size": 1, "models": [{"model": "qwen-example"}]}}),
            serde_json::json!({"success": true, "output": {"total": 2, "page_no": 2, "page_size": 1, "models": [{"model": "another-example"}]}}),
        ]).await;
        let endpoint = reqwest::Url::parse(&format!("{base_url}/api/v1/models")).unwrap();
        let models = super::list_qwen_models(&reqwest::Client::new(), endpoint, "fixture")
            .await
            .unwrap();
        assert_eq!(models, ["another-example", "qwen-example"]);
        let requests = server.await.unwrap();
        assert!(requests[0].starts_with("GET /api/v1/models?page_no=1&"));
        assert!(requests[1].starts_with("GET /api/v1/models?page_no=2&"));
        assert!(requests[0].contains("capabilities=TG&capabilities=Reasoning"));
    }

    #[tokio::test]
    async fn llm_model_lists_follow_ark_and_anthropic_protocols() {
        use super::{list_llm_models, LLMApiMode::ChatCompletions, LLMProviderType};
        let (base, server) = serve_model_list_pages(vec![serde_json::json!({"data": [
            {"id": "selectable", "api_supported": {"chat/completions": true}},
            {"id": "non-chat", "api_supported": {"contents/generations": true}},
            {"id": "shutdown", "status": "Shutdown", "api_supported": {"chat/completions": true}}
        ]})])
        .await;
        let models = list_llm_models(
            LLMProviderType::Volcengine,
            ChatCompletions,
            format!("{base}/api/v3/"),
            "fixture".into(),
        )
        .await
        .unwrap();
        assert_eq!(models, ["selectable"]);
        let requests = server.await.unwrap();
        assert!(requests[0].starts_with("GET /api/v3/models "));
        assert!(requests[0].contains("authorization: Bearer fixture"));

        let (base, server) = serve_model_list_pages(vec![
            serde_json::json!({"data": [{"id": "newer"}], "has_more": true, "last_id": "newer"}),
            serde_json::json!({"data": [{"id": "older"}], "has_more": false}),
        ])
        .await;
        let models = list_llm_models(
            LLMProviderType::Anthropic,
            ChatCompletions,
            base,
            "fixture".into(),
        )
        .await
        .unwrap();
        assert_eq!(models, ["newer", "older"]);
        let requests = server.await.unwrap();
        assert!(requests[0].starts_with("GET /v1/models?limit=100 "));
        assert!(requests[0].contains("x-api-key: fixture"));
        assert!(requests[0].contains("anthropic-version: 2023-06-01"));
        assert!(requests[1].starts_with("GET /v1/models?limit=100&after_id=newer "));
    }

    #[tokio::test]
    async fn list_gemini_models_rejects_wrong_schema_on_any_page() {
        let first_page = serde_json::json!({
            "models": [{ "name": "models/valid-model" }],
            "nextPageToken": "page-2",
        });
        let wrong_schema = serde_json::json!({ "data": [{ "id": "gpt-5" }] });
        for pages in [vec![wrong_schema.clone()], vec![first_page, wrong_schema]] {
            let (base_url, server) = serve_model_list_pages(pages).await;
            let err = super::list_gemini_models(Some(base_url), "fixture".into())
                .await
                .unwrap_err();
            server.await.unwrap();
            assert_eq!(err, "Gemini models response missing `models` field");
        }
    }
}
