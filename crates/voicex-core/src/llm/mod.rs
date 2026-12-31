//! Correction and model protocols shared by both desktop clients.
use crate::settings::{AppSettings, CustomLlmEndpoint, ReplacementRule};

pub mod catalog;
mod client;
mod config;
pub mod dictation;
pub mod post_processing;
pub mod probe;
mod provider;
pub mod provider_test;
pub mod reasoning;
mod timeout;

pub use catalog::list_llm_models;
use client::{ANTHROPIC_VERSION, anthropic_api_url};
pub use client::{LlmUsage, PromptBuildOptions, gemini_models_url};
pub use config::*;
pub use dictation::{
    LLM_PROVIDER_FOLLOW, active_custom_endpoint, build_llm_config_for_key,
    build_llm_config_from_settings, settings_for_llm_key, validate_llm_provider_key,
};
pub use provider::{LLMProvider, Message, create_provider, create_provider_for_config};
pub use provider_test::{
    LlmProviderProbeResult, ProbeError, probe_provider, probe_provider_with_error,
};
pub use reasoning::{ReasoningChoice, ReasoningSource, plan as reasoning_plan, supported_efforts};
pub use timeout::correction_timeout_for_text;

use crate::{
    gesture::ProcessingIntent,
    local_asr::Cancel,
    storage::{Database, HistoryRecord},
};
pub use client::{LLMClient, LLMError};
use dictation::{CorrectionRequest, eligible};
pub use dictation::{LLM_HISTORY_LIMIT, MIN_CORRECTION_CHARS};
use post_processing::{CompiledReplacementRule, PostProcessingService};
use reqwest::Client;
use std::sync::Arc;
use tokio::runtime::{Builder, Runtime};

/// Non-sensitive reason to show alongside the normal completion notice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Configuration,
    Timeout,
    Connection,
    Http(u16),
    InvalidReply,
}
impl From<LLMError> for Failure {
    fn from(error: LLMError) -> Self {
        match error {
            LLMError::HttpStatus { status, .. } => Self::Http(status),
            LLMError::HttpError(e) if e.is_timeout() => Self::Timeout,
            LLMError::HttpError(_) => Self::Connection,
            LLMError::InvalidConfig(_) | LLMError::InvalidRequest(_) => Self::Configuration,
            _ => Self::InvalidReply,
        }
    }
}

/// The session owner binds these together before queueing recognition.
pub struct Turn {
    pub id: u64,
    pub intent: ProcessingIntent,
    pub cancel: Cancel,
}

pub fn model_label(settings: &AppSettings, config: &LLMConfig) -> String {
    let provider = match config.provider_type {
        LLMProviderType::Volcengine => "Volcengine",
        LLMProviderType::Gemini => "Gemini",
        // A local connection label can be a person's name or a private URL.
        // Never copy it to history or usage statistics.
        LLMProviderType::Custom if settings.services.revision > 0 => "Custom",
        LLMProviderType::Custom => active_custom_endpoint(settings)
            .map(|e| e.name.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or("Custom"),
        _ => config.provider_type.display_name(),
    };
    format!("{} / {}", provider, config.model_name.trim())
}

use crate::settings::services::Task as ModelTask;
pub fn model_task(intent: ProcessingIntent) -> ModelTask {
    if intent == ProcessingIntent::TranslateEn {
        ModelTask::Translate
    } else {
        ModelTask::Polish
    }
}
/// Explicit history actions bypass hotkey switches and minimum length.
pub async fn history_request(
    settings: &AppSettings,
    text: &str,
    intent: ProcessingIntent,
    context: Vec<String>,
) -> Result<(String, String), Failure> {
    let selected = settings
        .task_settings(model_task(intent))
        .map_err(|_| Failure::Configuration)?;
    let settings = &*selected;
    validate_llm_provider_key(settings, LLM_PROVIDER_FOLLOW).map_err(|_| Failure::Configuration)?;
    let config = build_llm_config_from_settings(settings);
    if !config.missing_request_fields().is_empty()
        || (intent == ProcessingIntent::TranslateEn
            && settings.translation_prompt_template.trim().is_empty())
    {
        return Err(Failure::Configuration);
    }
    let model = model_label(settings, &config);
    let client = LLMClient::new(config);
    let request = CorrectionRequest::with_history(settings, text, intent, |_| context);
    let reply = request
        .send(&client)
        .await
        .map_err(|_| Failure::Timeout)??;
    if reply.trim().is_empty() {
        return Err(Failure::InvalidReply);
    }
    Ok((reply, model))
}

pub fn post_process_history(settings: &AppSettings, text: &str) -> String {
    PostProcessingService::process(
        text,
        settings.remove_trailing_punctuation,
        settings.short_sentence_threshold,
        settings.remove_blank_lines,
        &settings.replacement_rules,
    )
}

pub fn recent(db: &Database, limit: u32) -> Vec<String> {
    match db.get_history(limit, 0) {
        Ok(rows) => rows
            .into_iter()
            .filter(|r| r.error_code == 0)
            .map(|r| r.edited_text.unwrap_or(r.text))
            .filter(|text| !text.trim().is_empty())
            .collect(),
        Err(_) => {
            log::warn!("Failed to read Lab history for context");
            Vec::new()
        }
    }
}

fn finish(
    row: &mut HistoryRecord,
    settings: &AppSettings,
    rules: &[CompiledReplacementRule],
    reply: Option<String>,
    intent: ProcessingIntent,
) {
    if intent == ProcessingIntent::TranslateEn {
        // Keep the source even when the translation is identical or the request failed.
        row.original_text = Some(row.text.trim().to_owned());
        row.mode = intent.as_str().to_owned();
        if let Some(text) = reply {
            row.ai_correction_applied = text.trim() != row.text.trim();
            row.text = text;
        }
        return;
    }
    let text = reply.as_deref().unwrap_or(&row.text);
    let processed = PostProcessingService::process_compiled(
        text,
        settings.remove_trailing_punctuation,
        settings.short_sentence_threshold,
        settings.remove_blank_lines,
        rules,
    );
    row.ai_correction_applied = text.trim() != row.text.trim() || processed != text;
    if row.ai_correction_applied {
        if processed.trim() != row.text.trim() {
            row.original_text = Some(row.text.trim().to_owned());
        }
        row.mode = "assistant_corrected".into();
    }
    row.text = processed;
}

/// Owned by the dictation processor. The runtime is lazy, and only HEAD probes
/// run concurrently with capture/ASR. A new generation gets a fresh pool.
pub struct Polisher {
    rules: Arc<[CompiledReplacementRule]>,
    runtime: Option<Runtime>,
    pool: Option<(u64, Client)>,
}

impl Polisher {
    pub fn new(settings: &AppSettings) -> Self {
        Self {
            rules: PostProcessingService::compile_rules(&settings.replacement_rules),
            runtime: None,
            pool: None,
        }
    }

    /// Refresh only after the settings transaction succeeds. Keep the current
    /// runtime and HTTP pool, and leave compilation off the dictation path.
    pub fn update_rules(&mut self, rules: &[ReplacementRule]) {
        self.rules = PostProcessingService::compile_rules(rules);
    }

    fn connection(&mut self, id: u64, config: &LLMConfig) -> Result<(&Runtime, Client), Failure> {
        if !config.missing_request_fields().is_empty()
            || validate_endpoint(&config.base_url).is_err()
        {
            return Err(Failure::Configuration);
        }
        if self.runtime.is_none() {
            self.runtime = Some(
                Builder::new_multi_thread()
                    .worker_threads(1)
                    .enable_all()
                    .build()
                    .map_err(|_| Failure::Connection)?,
            );
        }
        if self.pool.as_ref().map(|p| p.0) != Some(id) {
            let builder =
                LLMClient::http_builder(config).redirect(reqwest::redirect::Policy::none());
            self.pool = Some((id, builder.build().map_err(|_| Failure::Connection)?));
        }
        Ok((
            self.runtime.as_ref().unwrap(),
            self.pool.as_ref().unwrap().1.clone(),
        ))
    }

    pub fn warm(&mut self, id: u64, settings: &AppSettings, reason: &'static str) {
        if !settings.enable_llm_correction && !settings.translation_enabled {
            return;
        }
        if !settings.services.tasks.is_empty()
            && settings.enable_llm_correction
            && settings.translation_enabled
            && settings.services.tasks.get(&ModelTask::Polish)
                != settings.services.tasks.get(&ModelTask::Translate)
        {
            return;
        }
        let task = if settings.enable_llm_correction {
            ModelTask::Polish
        } else {
            ModelTask::Translate
        };
        let Ok(selected) = settings.task_settings(task) else {
            return;
        };
        if validate_llm_provider_key(&selected, LLM_PROVIDER_FOLLOW).is_err() {
            return;
        }
        let config = build_llm_config_from_settings(&selected);
        if let Ok((runtime, http)) = self.connection(id, &config) {
            runtime.spawn(async move {
                probe::warm(http, &config, reason).await;
            });
        }
    }

    /// Returns only after the final post-processing pass. A cancelled result
    /// must never be sent to the injector or persisted as a failed correction.
    pub fn process(
        &mut self,
        turn: &Turn,
        db: &Database,
        settings: &AppSettings,
        row: &mut HistoryRecord,
        started: impl FnOnce(&str),
    ) -> Result<Option<Failure>, crate::local_asr::Error> {
        self.process_with_context(turn, |limit| recent(db, limit), settings, row, started)
    }

    // UI hosts can snapshot history on the DB thread before moving the
    // cancellable HTTP request onto the processing thread.
    pub fn process_with_context(
        &mut self,
        turn: &Turn,
        context: impl FnOnce(u32) -> Vec<String>,
        settings: &AppSettings,
        row: &mut HistoryRecord,
        started: impl FnOnce(&str),
    ) -> Result<Option<Failure>, crate::local_asr::Error> {
        use crate::local_asr::Error::Cancelled;
        let cancel = &turn.cancel;
        if cancel.is_cancelled() {
            return Err(Cancelled);
        }
        let mut reply = None;
        let mut failure = None;
        if eligible(settings, &row.text, turn.intent) {
            let selected = settings.task_settings(model_task(turn.intent));
            let Ok(settings) = selected.as_deref() else {
                // A missing pin cannot be attributed to the default account.
                self.pool = None;
                finish(row, settings, &self.rules, None, turn.intent);
                return Ok(Some(Failure::Configuration));
            };
            let mut config = build_llm_config_from_settings(settings);
            if validate_llm_provider_key(settings, LLM_PROVIDER_FOLLOW).is_err() {
                config.api_key.clear();
            }
            row.llm_model_name = Some(model_label(settings, &config));
            row.llm_invoked = true;
            started(&row.text);
            match self.connection(turn.id, &config) {
                Ok((runtime, http)) => {
                    let client = LLMClient::with_http(config, http).without_content_logging();
                    let request =
                        CorrectionRequest::with_history(settings, &row.text, turn.intent, context);
                    let result = runtime
                        .block_on(async {
                            tokio::select! {
                                biased;
                                _ = cancel.cancelled() => None,
                                response = request.send(&client) => Some(response),
                            }
                        })
                        .ok_or(Cancelled)?;
                    match result {
                        Ok(Ok(value)) if !value.trim().is_empty() => reply = Some(value),
                        Ok(Ok(_)) => failure = Some(Failure::InvalidReply),
                        Ok(Err(err)) => failure = Some(err.into()),
                        Err(_) => failure = Some(Failure::Timeout),
                    }
                }
                Err(err) => failure = Some(err),
            }
        }
        self.pool = None;
        if cancel.is_cancelled() {
            return Err(Cancelled);
        }
        finish(row, settings, &self.rules, reply, turn.intent);
        Ok(failure)
    }
}

pub fn validate_extra_body(raw: Option<&str>) -> Result<(), &'static str> {
    client::merge_extra_body(&mut serde_json::json!({}), raw)
        .map_err(|_| "额外请求参数必须是 JSON 对象")
}

/// Custom endpoints are base URLs. Credentials belong in the key field.
pub fn validate_endpoint(value: &str) -> Result<(), &'static str> {
    let url = reqwest::Url::parse(value).map_err(|_| "请输入完整的服务地址")?;
    if !matches!(url.scheme(), "https" | "http")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("服务地址只填写协议、主机和路径，密钥请单独填写");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ProcessingIntent::{Assistant, TranslateEn};

    #[test]
    fn short_or_disabled_text_never_enters_correction() {
        let mut prefs = AppSettings::default();
        assert!(!eligible(&prefs, "一二三四五六", Assistant));
        assert!(eligible(&prefs, "译", TranslateEn));
        assert!(!eligible(&prefs, " ", TranslateEn));
        prefs.translation_enabled = false;
        assert!(!eligible(&prefs, "一二三四五六", TranslateEn));
        prefs.enable_llm_correction = true;
        assert!(!eligible(&prefs, " 一二三四五\n", Assistant));
        assert!(eligible(&prefs, " 一二三四五六\n", Assistant));
    }
}
