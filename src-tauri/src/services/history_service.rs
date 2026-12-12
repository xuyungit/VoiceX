use chrono::Utc;
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager};
use uuid::Uuid;

use crate::asr::{AsrConfig, AsrPipelineMode, AsrProviderType, ColiRefinementMode};
use crate::commands::settings::AppSettings;
use crate::foreground_app::TargetAppIdentity;
use crate::services::sync_service::SyncService;
use crate::state::{ProcessingIntent, RecordingStyle};
use crate::storage;
use crate::storage::HistoryRecord;

pub const HISTORY_ERROR_NONE: i32 = 0;
pub const HISTORY_ERROR_ASR_FAILED: i32 = 1;

/// History `mode` of a translate-and-read record: the translation is the
/// text, the selection is the original, and there is no audio. Rows with this
/// mode never leave the machine, see [`HistoryService::translate_read_behavior`].
pub const HISTORY_MODE_TRANSLATE_READ: &str = "translate_read";

/// History `mode` prefix of a translated dictation (`translate_en`,
/// `translate_en_hands_free`, ...), from [`ProcessingIntent::TranslateEn`].
pub const HISTORY_MODE_TRANSLATE_PREFIX: &str = "translate_en";

/// Whether the sync server owns the account-wide usage counters.
///
/// With a complete sync configuration the server derives those totals and
/// pushes them back, so incrementing them locally would only be overwritten.
/// Without one, nothing else maintains them and the local increment is the
/// only writer. Reading stats follow the same rule as dictation, which is why
/// this lives here rather than being spelled out at each call site.
pub fn sync_owns_counters(settings: &AppSettings) -> bool {
    settings.sync_enabled
        && !settings.sync_server_url.trim().is_empty()
        && !settings.sync_token.trim().is_empty()
        && !settings.sync_shared_secret.trim().is_empty()
        && !settings.sync_device_name.trim().is_empty()
}

#[derive(Clone, Default)]
pub struct HistoryService;

struct PersistBehavior {
    update_stats: bool,
    enqueue_sync: bool,
    text_retention_days: u32,
    audio_retention_days: u32,
}

impl HistoryService {
    pub fn new() -> Self {
        Self
    }

    pub fn persist(
        &self,
        final_text: String,
        original_text: Option<String>,
        ai_correction_applied: bool,
        llm_invoked: bool,
        mode: String,
        duration_ms: Option<u64>,
        audio_path: Option<String>,
        asr_model_name: Option<String>,
        llm_model_name: Option<String>,
        app_handle: Option<AppHandle>,
    ) {
        if let Err(err) = self.persist_with_id(
            Uuid::new_v4(), final_text, original_text, ai_correction_applied,
            llm_invoked, mode, duration_ms, audio_path, asr_model_name,
            llm_model_name, None, app_handle,
        ) {
            log::error!("History not persisted: {err}");
        }
    }

    pub fn persist_with_id(
        &self,
        record_id: Uuid,
        final_text: String,
        original_text: Option<String>,
        ai_correction_applied: bool,
        llm_invoked: bool,
        mode: String,
        duration_ms: Option<u64>,
        audio_path: Option<String>,
        asr_model_name: Option<String>,
        llm_model_name: Option<String>,
        target_app: Option<TargetAppIdentity>,
        app_handle: Option<AppHandle>,
    ) -> Result<tauri::async_runtime::JoinHandle<Result<bool, String>>, String> {
        let settings = match storage::get_settings_cached() {
            Ok(s) => s,
            Err(e) => {
                log::warn!("History not persisted (failed to load settings): {}", e);
                return Err(e.to_string());
            }
        };

        let target_app = target_app.filter(|app| !app.is_self);
        let record = HistoryRecord {
            id: record_id.to_string(),
            timestamp: Utc::now().to_rfc3339(),
            text: final_text,
            original_text,
            ai_correction_applied,
            llm_invoked,
            mode,
            duration_ms: duration_ms.unwrap_or(0).min(i64::MAX as u64) as i64,
            audio_path,
            is_final: true,
            error_code: HISTORY_ERROR_NONE,
            error_message: None,
            source_device_id: None,
            source_device_name: None,
            asr_model_name,
            llm_model_name,
            edited_text: None,
            target_app_platform: target_app.as_ref().map(|app| app.platform.clone()),
            target_app_key: target_app.as_ref().map(|app| app.app_key.clone()),
            target_app_name: target_app.map(|app| app.app_name),
            has_edit_conflict: false,
            active_edit_id: None,
        };

        let behavior = Self::behavior_for_mode(&record.mode, &settings);
        self.persist_record(record, behavior, app_handle)
    }

    pub fn persist_failed_asr(
        &self,
        id: Uuid,
        mode: String,
        duration_ms: Option<u64>,
        audio_path: Option<String>,
        asr_model_name: Option<String>,
        error_message: String,
        draft: String,
        app_handle: Option<AppHandle>,
    ) -> Result<tauri::async_runtime::JoinHandle<Result<bool, String>>, String> {
        let settings = storage::get_settings_cached().map_err(|err| err.to_string())?;
        let trimmed_error = error_message.trim();
        let record = HistoryRecord {
            id: id.to_string(),
            timestamp: Utc::now().to_rfc3339(),
            text: draft,
            original_text: None,
            ai_correction_applied: false,
            llm_invoked: false,
            mode,
            duration_ms: duration_ms.unwrap_or(0).min(i64::MAX as u64) as i64,
            audio_path,
            is_final: true,
            error_code: HISTORY_ERROR_ASR_FAILED,
            error_message: if trimmed_error.is_empty() {
                None
            } else {
                Some(trimmed_error.to_string())
            },
            source_device_id: None,
            source_device_name: None,
            asr_model_name,
            llm_model_name: None,
            edited_text: None,
            target_app_platform: None,
            target_app_key: None,
            target_app_name: None,
            has_edit_conflict: false,
            active_edit_id: None,
        };

        self.persist_record(record, Self::local_failure_behavior(&settings), app_handle)
    }

    pub fn get_recent_history(&self, limit: u32) -> Vec<String> {
        match storage::get_history(limit, 0) {
            Ok(records) => records
                .into_iter()
                .filter(|r| r.error_code == HISTORY_ERROR_NONE)
                .map(|r| r.edited_text.unwrap_or(r.text))
                .filter(|text| !text.trim().is_empty())
                .collect(),
            Err(e) => {
                log::warn!("Failed to fetch history for context: {}", e);
                Vec::new()
            }
        }
    }

    pub fn resolve_mode(
        intent: ProcessingIntent,
        recording_style: Option<RecordingStyle>,
        corrected: bool,
    ) -> String {
        match (intent, recording_style) {
            (ProcessingIntent::Assistant, Some(RecordingStyle::PushToTalk)) => {
                "assistant_push_to_talk".to_string()
            }
            (ProcessingIntent::Assistant, Some(RecordingStyle::HandsFree)) => {
                "assistant_hands_free".to_string()
            }
            (ProcessingIntent::TranslateEn, Some(RecordingStyle::HandsFree)) => {
                "translate_en_hands_free".to_string()
            }
            (ProcessingIntent::TranslateEn, Some(RecordingStyle::PushToTalk)) => {
                "translate_en_push_to_talk".to_string()
            }
            (ProcessingIntent::Assistant, None) => {
                if corrected {
                    "assistant_corrected".to_string()
                } else {
                    "assistant_raw".to_string()
                }
            }
            (ProcessingIntent::TranslateEn, None) => "translate_en".to_string(),
        }
    }

    fn persist_record(
        &self,
        record: HistoryRecord,
        behavior: PersistBehavior,
        app_handle: Option<AppHandle>,
    ) -> Result<tauri::async_runtime::JoinHandle<Result<bool, String>>, String> {
        // A session may reset the HUD before this database task runs. Keep
        // the updater out until its text and outbox entry are safely stored.
        let work = app_handle
            .as_ref()
            .map(|app| {
                app.state::<crate::updater::UpdateService>()
                    .work_gate()
                    .try_work()
                    .ok_or_else(|| "Update installation is in progress".to_string())
            })
            .transpose()?;
        let handle_for_emit = app_handle;

        Ok(tauri::async_runtime::spawn_blocking(move || {
            let _work = work;
            let mut record = record;
            if record.source_device_id.is_none() {
                record.source_device_id = Some(storage::get_or_create_device_id().map_err(|err| {
                    log::warn!("Failed to resolve history device ID: {}", err);
                    err.to_string()
                })?);
            }

            let persisted =
                storage::insert_local_history_record_with_stats(&record, behavior.update_stats)
                    .map_err(|err| {
                        log::warn!("Failed to persist history: {}", err);
                        err.to_string()
                    })?;
            if !persisted {
                return Ok(false);
            }

            if behavior.enqueue_sync {
                if let Some(app) = handle_for_emit.as_ref() {
                    let sync = app.state::<SyncService>();
                    sync.request_sync_now();
                }
            }
            if let Some(app) = handle_for_emit.as_ref() {
                app.state::<crate::sync_v2::engine::SyncV2Service>()
                    .notify_local_change();
            }

            if let Err(err) = storage::cleanup_history_retention(
                behavior.text_retention_days,
                behavior.audio_retention_days,
            ) {
                log::warn!("Failed to apply history retention: {}", err);
            }

            if let Some(app) = handle_for_emit {
                let _ = app.emit("history:updated", json!({ "id": record.id }));
            }
            Ok(true)
        }))
    }

    fn completed_behavior(settings: &AppSettings) -> PersistBehavior {
        let sync_ready = sync_owns_counters(settings);

        PersistBehavior {
            update_stats: !sync_ready,
            enqueue_sync: sync_ready,
            text_retention_days: if settings.sync_enabled {
                0
            } else {
                settings.text_retention_days
            },
            audio_retention_days: settings.audio_retention_days,
        }
    }

    fn behavior_for_mode(mode: &str, settings: &AppSettings) -> PersistBehavior {
        if mode == HISTORY_MODE_TRANSLATE_READ {
            Self::translate_read_behavior(settings)
        } else {
            Self::completed_behavior(settings)
        }
    }

    /// Translations stay on this machine and out of the counters.
    ///
    /// The usage counters (total input characters, AI corrections, and the
    /// characters-per-minute rate derived from them) describe dictation. A
    /// 5000-character translation with zero duration would distort all three,
    /// on this device and on the sync server, which adds every uploaded row to
    /// its account totals without looking at the mode and cannot be taught
    /// otherwise without a redeploy. So these rows are neither uploaded nor
    /// counted. Retention keeps the normal rule: this persist must never prune
    /// synced rows that the dictation path would keep.
    fn translate_read_behavior(settings: &AppSettings) -> PersistBehavior {
        PersistBehavior {
            update_stats: false,
            enqueue_sync: false,
            ..Self::completed_behavior(settings)
        }
    }

    fn local_failure_behavior(settings: &AppSettings) -> PersistBehavior {
        PersistBehavior {
            update_stats: false,
            enqueue_sync: false,
            text_retention_days: settings.text_retention_days,
            audio_retention_days: settings.audio_retention_days,
        }
    }

    pub fn resolve_asr_model_name(settings: &AppSettings) -> Option<String> {
        Self::asr_model_from_config(&AsrConfig::from(settings))
    }

    pub(crate) fn asr_model_from_config(config: &AsrConfig) -> Option<String> {
        Self::asr_model_for_mode(config, config.pipeline_mode())
    }

    /// Credit a separate refinement only once it supplies the final text.
    /// Volcengine's native two-pass recognition uses one stream throughout.
    pub(crate) fn initial_asr_model(config: &AsrConfig) -> Option<String> {
        let mode = match config.pipeline_mode() {
            AsrPipelineMode::RealtimeWithFinalPass
                if config.provider_type != AsrProviderType::Volcengine =>
            {
                AsrPipelineMode::Realtime
            }
            mode => mode,
        };
        Self::asr_model_for_mode(config, mode)
    }

    fn asr_model_for_mode(config: &AsrConfig, mode: AsrPipelineMode) -> Option<String> {
        let snapshot = match config.provider_type {
            AsrProviderType::Google => Some("Google / chirp_3".to_string()),
            AsrProviderType::FunAsr => Self::format_provider_model("Fun-ASR", &config.funasr_model),
            AsrProviderType::Volcengine => match mode {
                AsrPipelineMode::Batch => Some("Volcengine / bigmodel_nostream".to_string()),
                AsrPipelineMode::RealtimeWithFinalPass => {
                    Some("Volcengine / bigmodel_async + native two-pass".to_string())
                }
                AsrPipelineMode::Realtime => Some("Volcengine / bigmodel_async".to_string()),
            },
            AsrProviderType::Qwen => match mode {
                AsrPipelineMode::Batch => Self::qwen_batch_model_name(&config.qwen_batch_model),
                AsrPipelineMode::RealtimeWithFinalPass => {
                    Self::qwen_realtime_batch_refine_model_name(
                        &config.qwen_model,
                        &config.qwen_batch_model,
                    )
                }
                AsrPipelineMode::Realtime => {
                    Self::format_provider_model("Qwen", &config.qwen_model)
                }
            },
            AsrProviderType::Gemini => Self::format_provider_model("Gemini", &config.gemini_model),
            AsrProviderType::GeminiLive => {
                if mode == AsrPipelineMode::RealtimeWithFinalPass {
                    Self::gemini_realtime_batch_refine_model_name(
                        &config.gemini_live_model,
                        &config.gemini_model,
                    )
                } else {
                    Self::format_provider_model("Gemini Live", &config.gemini_live_model)
                }
            }
            AsrProviderType::Cohere => Self::format_provider_model("Cohere", &config.cohere_model),
            AsrProviderType::OpenAI => match mode {
                AsrPipelineMode::Realtime => {
                    Self::format_provider_model("OpenAI Realtime", &config.openai_asr_model)
                }
                AsrPipelineMode::RealtimeWithFinalPass => {
                    Self::openai_realtime_batch_refine_model_name(
                        &config.openai_asr_model,
                        &config.openai_asr_refine_model,
                    )
                }
                AsrPipelineMode::Batch => {
                    Self::format_provider_model("OpenAI", &config.openai_asr_model)
                }
            },
            AsrProviderType::ElevenLabs => match mode {
                AsrPipelineMode::Batch => {
                    Self::elevenlabs_batch_model_name(&config.elevenlabs_batch_model)
                }
                AsrPipelineMode::RealtimeWithFinalPass => {
                    Self::elevenlabs_realtime_batch_refine_model_name(
                        &config.elevenlabs_realtime_model,
                        &config.elevenlabs_batch_model,
                    )
                }
                AsrPipelineMode::Realtime => {
                    Self::elevenlabs_realtime_model_name(&config.elevenlabs_realtime_model)
                }
            },
            AsrProviderType::Soniox => Self::format_provider_model("Soniox", &config.soniox_model),
            AsrProviderType::StepAudio => {
                Self::format_provider_model("StepAudio", &config.stepaudio_model)
            }
            AsrProviderType::Mimo => Self::format_provider_model("MiMo", &config.mimo_model),
            AsrProviderType::DeepSeek => Some("DeepSeek ASR".to_string()),
            AsrProviderType::Baidu => Self::format_provider_model(
                config.provider_type.display_name(),
                &crate::asr::baidu_client::model(),
            ),
            AsrProviderType::Tencent => Self::format_provider_model(
                config.provider_type.display_name(),
                &config.tencent_asr_model,
            ),
            AsrProviderType::QwenLocal => {
                Self::format_provider_model("Local / Qwen3-ASR", &config.qwen_local_model)
            }
            AsrProviderType::TranscribeLocal => Self::format_provider_model(
                "Local / transcribe.cpp",
                &config.transcribe_local_model,
            ),
            AsrProviderType::Coli => match mode {
                AsrPipelineMode::Batch => Some(format!(
                    "Local / coli / batch / {}",
                    config
                        .coli_final_refinement_mode
                        .cli_model_name()
                        .unwrap_or("sensevoice")
                )),
                AsrPipelineMode::RealtimeWithFinalPass => match config.coli_final_refinement_mode {
                    ColiRefinementMode::SenseVoice => {
                        Some("Local / coli / stream + sensevoice refine".to_string())
                    }
                    ColiRefinementMode::Whisper => {
                        Some("Local / coli / stream + whisper refine".to_string())
                    }
                    ColiRefinementMode::Off => Some("Local / coli / sensevoice-small".to_string()),
                },
                AsrPipelineMode::Realtime => Some("Local / coli / sensevoice-small".to_string()),
            },
        };

        snapshot.and_then(Self::normalize_snapshot)
    }

    pub fn elevenlabs_realtime_model_name(model: &str) -> Option<String> {
        let default = crate::asr::models::default_model("elevenlabsRealtime");
        Some(format!(
            "ElevenLabs / {}",
            Self::normalize_model_or_default(model, &default)
        ))
    }

    pub fn elevenlabs_batch_model_name(model: &str) -> Option<String> {
        let default = crate::asr::models::default_model("elevenlabsBatch");
        Some(format!(
            "ElevenLabs / {}",
            Self::normalize_model_or_default(model, &default)
        ))
    }

    pub fn elevenlabs_realtime_batch_refine_model_name(
        realtime_model: &str,
        batch_model: &str,
    ) -> Option<String> {
        let realtime_default = crate::asr::models::default_model("elevenlabsRealtime");
        let batch_default = crate::asr::models::default_model("elevenlabsBatch");
        Some(format!(
            "ElevenLabs / {} + batch refine({})",
            Self::normalize_model_or_default(realtime_model, &realtime_default),
            Self::normalize_model_or_default(batch_model, &batch_default)
        ))
    }

    pub fn qwen_realtime_batch_refine_model_name(
        realtime_model: &str,
        batch_model: &str,
    ) -> Option<String> {
        Some(format!(
            "Qwen / {} + batch refine({})",
            Self::normalize_model_or_default(realtime_model, "qwen3-asr-flash-realtime"),
            Self::normalize_model_or_default(batch_model, "qwen3-asr-flash")
        ))
    }

    pub fn qwen_batch_model_name(model: &str) -> Option<String> {
        Some(format!(
            "Qwen / {}",
            Self::normalize_model_or_default(model, "qwen3-asr-flash")
        ))
    }

    pub fn openai_realtime_batch_refine_model_name(
        model: &str,
        refine_model: &str,
    ) -> Option<String> {
        let model = Self::normalize_model_or_default(model, "gpt-4o-transcribe");
        Some(format!(
            "OpenAI / {} + batch refine({})",
            model, refine_model
        ))
    }

    pub fn gemini_realtime_batch_refine_model_name(model: &str, batch_model: &str) -> Option<String> {
        Some(format!("Gemini / {} + batch refine({})", model, batch_model))
    }

    pub fn resolve_llm_model_name(settings: &AppSettings) -> Option<String> {
        let snapshot = match settings.llm_provider_type.as_str() {
            "openai" => Self::format_provider_model("OpenAI", &settings.llm_openai_model),
            "qwen" => Self::format_provider_model("Qwen", &settings.llm_qwen_model),
            "deepseek" => Self::format_provider_model("DeepSeek", &settings.llm_deepseek_model),
            "gemini" => Self::format_provider_model("Gemini", &settings.llm_gemini_model),
            "anthropic" => Self::format_provider_model("Anthropic", &settings.llm_anthropic_model),
            "custom" => {
                let endpoint = crate::commands::settings::active_custom_endpoint(settings);
                let label = endpoint
                    .map(|e| {
                        let name = e.name.trim();
                        if name.is_empty() {
                            "Custom".to_string()
                        } else {
                            name.to_string()
                        }
                    })
                    .unwrap_or_else(|| "Custom".to_string());
                let model = endpoint.map(|e| e.model.as_str()).unwrap_or("");
                Self::format_provider_model(&label, model)
            }
            _ => Self::format_provider_model("Volcengine", &settings.llm_volcengine_model),
        };

        snapshot.and_then(Self::normalize_snapshot)
    }

    pub fn llm_model_for_record(llm_invoked: bool, snapshot: Option<String>) -> Option<String> {
        if llm_invoked {
            snapshot.and_then(Self::normalize_snapshot)
        } else {
            None
        }
    }

    pub fn format_provider_model(provider: &str, model: &str) -> Option<String> {
        let model = model.trim();
        if model.is_empty() {
            Some(provider.to_string())
        } else {
            Some(format!("{} / {}", provider, model))
        }
    }

    fn normalize_model_or_default(model: &str, default_model: &str) -> String {
        let trimmed = model.trim();
        if trimmed.is_empty() {
            default_model.to_string()
        } else {
            trimmed.to_string()
        }
    }

    fn normalize_snapshot(value: String) -> Option<String> {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{HistoryService, HISTORY_MODE_TRANSLATE_READ};
    use crate::commands::settings::AppSettings;

    fn sync_ready_settings() -> AppSettings {
        let mut settings = AppSettings::default();
        settings.sync_enabled = true;
        settings.sync_server_url = "https://sync.example".to_string();
        settings.sync_token = "token".to_string();
        settings.sync_shared_secret = "secret".to_string();
        settings.sync_device_name = "mac".to_string();
        settings.text_retention_days = 30;
        settings
    }

    #[test]
    fn translate_read_rows_stay_local_and_uncounted_when_sync_is_ready() {
        let settings = sync_ready_settings();
        let translate = HistoryService::behavior_for_mode(HISTORY_MODE_TRANSLATE_READ, &settings);
        let dictation = HistoryService::behavior_for_mode("assistant_corrected", &settings);

        assert!(dictation.enqueue_sync);
        assert!(!translate.enqueue_sync);
        assert!(!translate.update_stats);
        // Same retention as the dictation path, so a translation persist never
        // prunes synced rows that dictation would keep.
        assert_eq!(translate.text_retention_days, dictation.text_retention_days);
        assert_eq!(
            translate.audio_retention_days,
            dictation.audio_retention_days
        );
    }

    #[test]
    fn translate_read_rows_are_uncounted_without_sync_too() {
        let settings = AppSettings::default();
        let translate = HistoryService::behavior_for_mode(HISTORY_MODE_TRANSLATE_READ, &settings);
        let dictation = HistoryService::behavior_for_mode("assistant_raw", &settings);

        assert!(dictation.update_stats && !dictation.enqueue_sync);
        assert!(!translate.update_stats && !translate.enqueue_sync);
    }

    #[test]
    fn elevenlabs_snapshots_use_shared_defaults_when_models_are_empty() {
        let realtime = crate::asr::models::default_model("elevenlabsRealtime");
        let batch = crate::asr::models::default_model("elevenlabsBatch");
        assert_eq!(
            HistoryService::elevenlabs_realtime_batch_refine_model_name(" ", ""),
            Some(format!("ElevenLabs / {realtime} + batch refine({batch})"))
        );
        assert_eq!(
            HistoryService::elevenlabs_realtime_model_name(" "),
            Some(format!("ElevenLabs / {realtime}"))
        );
    }

    #[test]
    fn resolve_asr_model_name_for_elevenlabs_refine_uses_shared_helper() {
        let mut settings = AppSettings::default();
        settings.asr_provider_type = "elevenlabs".to_string();
        settings.elevenlabs_recognition_mode = "realtime".to_string();
        settings.elevenlabs_post_recording_refine = "batch_refine".to_string();
        settings.elevenlabs_realtime_model = "scribe_v2_realtime".to_string();
        settings.elevenlabs_batch_model = "scribe_v2".to_string();

        assert_eq!(
            HistoryService::resolve_asr_model_name(&settings).as_deref(),
            Some("ElevenLabs / scribe_v2_realtime + batch refine(scribe_v2)")
        );
    }

    #[test]
    fn resolve_asr_model_name_for_qwen_refine_uses_shared_helper() {
        let mut settings = AppSettings::default();
        settings.asr_provider_type = "qwen".to_string();
        settings.qwen_asr_recognition_mode = "realtime".to_string();
        settings.qwen_asr_post_recording_refine = true;
        settings.qwen_asr_model = "qwen3-asr-flash-realtime".to_string();
        settings.qwen_asr_batch_model = "qwen3-asr-flash".to_string();

        assert_eq!(
            HistoryService::resolve_asr_model_name(&settings).as_deref(),
            Some("Qwen / qwen3-asr-flash-realtime + batch refine(qwen3-asr-flash)")
        );
    }

    #[test]
    fn resolve_asr_model_name_for_openai_refine_uses_shared_helper() {
        let mut settings = AppSettings::default();
        settings.asr_provider_type = "openai".to_string();
        settings.openai_asr_mode = "realtime".to_string();
        settings.openai_asr_post_recording_refine = "batch_refine".to_string();
        settings.openai_asr_model = "gpt-4o-transcribe".to_string();

        assert_eq!(
            HistoryService::resolve_asr_model_name(&settings).as_deref(),
            Some("OpenAI / gpt-4o-transcribe + batch refine(gpt-transcribe)")
        );
    }

    #[test]
    fn resolve_asr_model_name_for_qwen_batch_uses_batch_model() {
        let mut settings = AppSettings::default();
        settings.asr_provider_type = "qwen".to_string();
        settings.qwen_asr_recognition_mode = "batch".to_string();
        settings.qwen_asr_batch_model = "qwen3-asr-flash".to_string();

        assert_eq!(
            HistoryService::resolve_asr_model_name(&settings).as_deref(),
            Some("Qwen / qwen3-asr-flash")
        );
    }

    #[test]
    fn resolve_asr_model_name_for_volcengine_native_two_pass_reflects_mode() {
        let mut settings = AppSettings::default();
        settings.asr_provider_type = "volcengine".to_string();
        settings.asr_ws_url =
            "wss://openspeech.bytedance.com/api/v3/sauc/bigmodel_async".to_string();
        settings.enable_nonstream = true;

        assert_eq!(
            HistoryService::resolve_asr_model_name(&settings).as_deref(),
            Some("Volcengine / bigmodel_async + native two-pass")
        );
    }

    #[test]
    fn resolve_asr_model_name_for_volcengine_nostream_reflects_mode() {
        let mut settings = AppSettings::default();
        settings.asr_provider_type = "volcengine".to_string();
        settings.asr_ws_url =
            "wss://openspeech.bytedance.com/api/v3/sauc/bigmodel_nostream".to_string();
        settings.enable_nonstream = false;

        assert_eq!(
            HistoryService::resolve_asr_model_name(&settings).as_deref(),
            Some("Volcengine / bigmodel_nostream")
        );
    }

    #[test]
    fn initial_model_keeps_native_two_pass_and_the_selected_coli_batch_model() {
        use crate::asr::{AsrConfig, AsrProviderType, ColiRefinementMode};
        let mut config = AsrConfig {
            provider_type: AsrProviderType::Volcengine,
            enable_nonstream: true,
            ws_url: "wss://example.invalid/bigmodel_async".into(),
            coli_realtime: false,
            coli_final_refinement_mode: ColiRefinementMode::Whisper,
            ..Default::default()
        };
        assert_eq!(
            HistoryService::initial_asr_model(&config).as_deref(),
            Some("Volcengine / bigmodel_async + native two-pass")
        );
        config.provider_type = AsrProviderType::Coli;
        assert_eq!(
            HistoryService::initial_asr_model(&config).as_deref(),
            Some("Local / coli / batch / whisper")
        );
    }

    #[test]
    fn resolve_asr_model_name_for_soniox_stays_realtime_only() {
        let mut settings = AppSettings::default();
        settings.asr_provider_type = "soniox".to_string();
        settings.soniox_model = "stt-rt-v4".to_string();

        assert_eq!(
            HistoryService::resolve_asr_model_name(&settings).as_deref(),
            Some("Soniox / stt-rt-v4")
        );
    }
}
