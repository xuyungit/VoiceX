//! Optional correction pipeline. Both hosts compile the original protocol code.
use crate::settings::{AppSettings, CustomLlmEndpoint, ReplacementRule};

#[path = "../../../../src-tauri/src/llm/client.rs"]
#[allow(
    dead_code,
    reason = "The reading and retry APIs are only used by the original host."
)]
mod client;
#[path = "../../../../src-tauri/src/llm/config.rs"]
pub(crate) mod config;
#[path = "../../../../src-tauri/src/llm/dictation.rs"]
mod dictation;
#[path = "../../../../src-tauri/src/services/post_processing_service.rs"]
#[allow(
    dead_code,
    reason = "Dictation uses the precompiled variant of the shared processor."
)]
mod post_processing;
#[path = "../../../../src-tauri/src/llm/probe.rs"]
mod probe;
#[path = "../../../../src-tauri/src/llm/provider.rs"]
mod provider;
#[path = "../../../../src-tauri/src/llm/reasoning.rs"]
mod reasoning;
#[path = "../../../../src-tauri/src/llm/timeout.rs"]
mod timeout;

pub use config::{default_gemini_base_url, LLMApiMode, LLMConfig, LLMProviderType};
pub use dictation::{active_custom_endpoint, build_llm_config_from_settings};
pub use reasoning::{supported_efforts, ReasoningChoice};

use crate::{
    local_asr::Cancel,
    storage::{Database, HistoryRecord},
};
use client::{LLMClient, LLMError, PromptBuildOptions};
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

fn eligible(settings: &AppSettings, text: &str) -> bool {
    settings.enable_llm_correction && dictation::long_enough_for_correction(text)
}

fn model_label(settings: &AppSettings, config: &LLMConfig) -> String {
    let provider = match config.provider_type {
        LLMProviderType::Volcengine => "Volcengine",
        LLMProviderType::Gemini => "Gemini",
        LLMProviderType::Custom => active_custom_endpoint(settings)
            .map(|e| e.name.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or("Custom"),
        _ => config.provider_type.display_name(),
    };
    format!("{} / {}", provider, config.model_name.trim())
}

fn recent(db: &Database) -> Vec<String> {
    match db.get_history(LLM_HISTORY_LIMIT, 0) {
        Ok(rows) => rows
            .into_iter()
            .filter(|r| r.error_code == 0)
            .map(|r| r.edited_text.unwrap_or(r.text))
            .filter(|text| !text.trim().is_empty())
            .collect(),
        Err(_) => {
            log::warn!("Failed to read Lab history for correction");
            Vec::new()
        }
    }
}

fn finish(
    row: &mut HistoryRecord,
    settings: &AppSettings,
    rules: &[CompiledReplacementRule],
    reply: Option<String>,
) {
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

/// Owned by the database worker. The runtime is lazy, and only HEAD probes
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
            let mut builder = Client::builder().redirect(reqwest::redirect::Policy::none());
            if reqwest::Url::parse(&config.base_url).is_ok_and(|url| {
                matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
            }) {
                builder = builder.no_proxy();
            }
            self.pool = Some((id, builder.build().map_err(|_| Failure::Connection)?));
        }
        Ok((
            self.runtime.as_ref().unwrap(),
            self.pool.as_ref().unwrap().1.clone(),
        ))
    }

    pub fn warm(&mut self, id: u64, settings: &AppSettings, reason: &'static str) {
        if !settings.enable_llm_correction {
            return;
        }
        let config = build_llm_config_from_settings(settings);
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
        id: u64,
        db: &Database,
        settings: &AppSettings,
        row: &mut HistoryRecord,
        cancel: &Cancel,
        started: impl FnOnce(&str),
    ) -> Result<Option<Failure>, crate::local_asr::Error> {
        use crate::local_asr::Error::Cancelled;
        if cancel.is_cancelled() {
            return Err(Cancelled);
        }
        let mut reply = None;
        let mut failure = None;
        if eligible(settings, &row.text) {
            let config = build_llm_config_from_settings(settings);
            let history = settings.enable_llm_history_context.then(|| recent(db));
            row.llm_model_name = Some(model_label(settings, &config));
            row.llm_invoked = true;
            started(&row.text);
            match self.connection(id, &config) {
                Ok((runtime, http)) => {
                    let client = LLMClient::with_http(config, http).without_content_logging();
                    let text = row.text.trim();
                    let request = client.correct(
                        text,
                        &settings.llm_prompt_template,
                        &settings.dictionary_text,
                        history.as_deref(),
                        PromptBuildOptions::default(),
                    );
                    let result = runtime.block_on(async {
                        tokio::select! {
                            biased;
                            _ = cancel.cancelled() => None,
                            response = tokio::time::timeout(timeout::correction_timeout_for_text(text), request) => Some(response),
                        }
                    }).ok_or(Cancelled)?;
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
        finish(row, settings, &self.rules, reply);
        Ok(failure)
    }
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

    #[test]
    fn short_or_disabled_text_never_enters_correction() {
        let mut prefs = AppSettings::default();
        assert!(!eligible(&prefs, "一二三四五六"));
        prefs.enable_llm_correction = true;
        assert!(!eligible(&prefs, " 一二三四五\n"));
        assert!(eligible(&prefs, " 一二三四五六\n"));
    }
}
