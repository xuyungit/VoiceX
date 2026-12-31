//! Provider selection and thresholds shared by both dictation hosts.
use super::{
    AppSettings, CustomLlmEndpoint, LLMApiMode, LLMConfig, LLMProviderType, ProcessingIntent,
    ReasoningChoice,
    client::{LLMClient, PromptBuildOptions},
    timeout::correction_timeout_for_text,
};

/// Apply a provider dropdown selection key (`volcengine` | `openai` | `qwen` |
/// `deepseek` | `gemini` | `anthropic` | `custom:<id>`) onto a settings struct. Used by re-transcribe provider overrides.
pub fn apply_llm_provider_selection(settings: &mut AppSettings, key: &str) {
    if let Some(id) = key.strip_prefix("custom:") {
        settings.llm_provider_type = "custom".to_string();
        settings.llm_active_custom_endpoint_id = id.to_string();
    } else {
        settings.llm_provider_type = key.to_string();
    }
}

/// `tts_llm_provider_key` value meaning "whatever the LLM page has active".
pub const LLM_PROVIDER_FOLLOW: &str = "follow";

/// Reading a selection or document must never redirect text to a different
/// endpoint if the named endpoint has been removed. Check before using the
/// general settings resolver, which can default to the first custom endpoint.
pub fn validate_llm_provider_key(settings: &AppSettings, key: &str) -> Result<(), String> {
    let key = key.trim();
    let provider = if key.is_empty() || key == LLM_PROVIDER_FOLLOW {
        settings.llm_provider_type.as_str()
    } else {
        key
    };
    let id = if let Some(id) = key.strip_prefix("custom:") {
        id
    } else {
        match serde_json::from_value::<LLMProviderType>(provider.into()) {
            Ok(LLMProviderType::Custom) => settings.llm_active_custom_endpoint_id.as_str(),
            Ok(_) => return Ok(()),
            Err(_) => return Err(format!("unknown LLM provider '{provider}'")),
        }
    };
    if id.is_empty()
        || !settings
            .llm_custom_endpoints
            .iter()
            .any(|endpoint| endpoint.id == id)
    {
        return Err(format!(
            "custom LLM endpoint '{id}' was not found in settings"
        ));
    }
    Ok(())
}

/// The settings as the LLM layer should see them for provider `key`.
///
/// `follow` (or an empty key) is the LLM page's own selection, returned as-is.
/// Any other key — a provider name or `custom:<id>` — is applied onto a copy
/// exactly the way the LLM page would apply it, so `build_llm_config_from_settings`
/// and `HistoryService::resolve_llm_model_name` both see the same provider
/// without either learning about the reading feature.
pub fn settings_for_llm_key<'a>(
    settings: &'a AppSettings,
    key: &str,
) -> std::borrow::Cow<'a, AppSettings> {
    let key = key.trim();
    if key.is_empty() || key == LLM_PROVIDER_FOLLOW {
        return std::borrow::Cow::Borrowed(settings);
    }
    let mut selected = settings.clone();
    apply_llm_provider_selection(&mut selected, key);
    std::borrow::Cow::Owned(selected)
}

pub fn build_llm_config_for_key(settings: &AppSettings, key: &str) -> LLMConfig {
    build_llm_config_from_settings(&settings_for_llm_key(settings, key))
}

pub const LLM_HISTORY_LIMIT: u32 = 5;
pub const MIN_CORRECTION_CHARS: usize = 5;

fn long_enough_for_correction(text: &str) -> bool {
    text.trim().chars().nth(MIN_CORRECTION_CHARS).is_some()
}

/// Resolve the active custom endpoint (selected one, else the first defined one).
pub fn active_custom_endpoint(settings: &AppSettings) -> Option<&CustomLlmEndpoint> {
    settings
        .llm_custom_endpoints
        .iter()
        .find(|endpoint| endpoint.id == settings.llm_active_custom_endpoint_id)
        .or_else(|| {
            if settings.services.revision == 0 {
                settings.llm_custom_endpoints.first()
            } else {
                None
            }
        })
}

pub fn build_llm_config_from_settings(settings: &AppSettings) -> LLMConfig {
    let provider_type = LLMProviderType::from_str(&settings.llm_provider_type);

    match provider_type {
        LLMProviderType::Volcengine => LLMConfig {
            provider_type: LLMProviderType::Volcengine,
            base_url: settings.llm_volcengine_base_url.clone(),
            api_key: settings.llm_volcengine_api_key.clone(),
            model_name: settings.llm_volcengine_model.clone(),
            api_mode: LLMApiMode::ChatCompletions,
            reasoning: ReasoningChoice::from_setting(
                settings.llm_volcengine_reasoning_effort.as_deref(),
            ),
            openai_service_tier: None,
            extra_body: None,
        },
        LLMProviderType::Openai => LLMConfig {
            provider_type: LLMProviderType::Openai,
            base_url: settings.llm_openai_base_url.trim().to_string(),
            api_key: settings.llm_openai_api_key.clone(),
            model_name: settings.llm_openai_model.clone(),
            api_mode: LLMApiMode::ChatCompletions,
            reasoning: ReasoningChoice::from_setting(
                settings.llm_openai_reasoning_effort.as_deref(),
            ),
            openai_service_tier: Some(settings.llm_openai_service_tier),
            extra_body: None,
        },
        LLMProviderType::Qwen => LLMConfig {
            provider_type: LLMProviderType::Qwen,
            base_url: settings.llm_qwen_base_url.clone(),
            api_key: settings.llm_qwen_api_key.clone(),
            model_name: settings.llm_qwen_model.clone(),
            api_mode: LLMApiMode::ChatCompletions,
            reasoning: ReasoningChoice::from_setting(settings.llm_qwen_reasoning_effort.as_deref()),
            openai_service_tier: None,
            extra_body: None,
        },
        LLMProviderType::Deepseek => LLMConfig {
            provider_type: LLMProviderType::Deepseek,
            base_url: settings.llm_deepseek_base_url.clone(),
            api_key: settings.llm_deepseek_api_key.clone(),
            model_name: settings.llm_deepseek_model.clone(),
            api_mode: LLMApiMode::ChatCompletions,
            reasoning: ReasoningChoice::from_setting(
                settings.llm_deepseek_reasoning_effort.as_deref(),
            ),
            openai_service_tier: None,
            extra_body: None,
        },
        LLMProviderType::Gemini => LLMConfig {
            provider_type: LLMProviderType::Gemini,
            base_url: crate::llm::default_gemini_base_url().to_string(),
            api_key: settings.llm_gemini_api_key.clone(),
            model_name: settings.llm_gemini_model.clone(),
            api_mode: LLMApiMode::Gemini,
            reasoning: ReasoningChoice::from_setting(
                settings.llm_gemini_reasoning_effort.as_deref(),
            ),
            openai_service_tier: None,
            extra_body: None,
        },
        LLMProviderType::Anthropic => LLMConfig {
            provider_type: LLMProviderType::Anthropic,
            base_url: settings.llm_anthropic_base_url.clone(),
            api_key: settings.llm_anthropic_api_key.clone(),
            model_name: settings.llm_anthropic_model.clone(),
            api_mode: LLMApiMode::ChatCompletions,
            reasoning: ReasoningChoice::from_setting(
                settings.llm_anthropic_reasoning_effort.as_deref(),
            ),
            openai_service_tier: None,
            extra_body: None,
        },
        LLMProviderType::Custom => {
            let endpoint = active_custom_endpoint(settings);
            LLMConfig {
                provider_type: LLMProviderType::Custom,
                base_url: endpoint.map(|e| e.base_url.clone()).unwrap_or_default(),
                api_key: endpoint.map(|e| e.api_key.clone()).unwrap_or_default(),
                model_name: endpoint.map(|e| e.model.clone()).unwrap_or_default(),
                api_mode: endpoint
                    .map(|e| LLMApiMode::from_str(&e.api_mode))
                    .unwrap_or_default(),
                reasoning: ReasoningChoice::from_setting(
                    endpoint.map(|e| e.reasoning_effort.as_str()),
                ),
                openai_service_tier: None,
                extra_body: endpoint.and_then(|e| non_empty(Some(&e.extra_body))),
            }
        }
    }
}

/// A settings string as an optional value: blank means "not set".
fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

pub fn eligible(settings: &AppSettings, text: &str, intent: ProcessingIntent) -> bool {
    let enabled = match intent {
        ProcessingIntent::Assistant => settings.enable_llm_correction,
        ProcessingIntent::TranslateEn => settings.translation_enabled,
    };
    let trimmed = text.trim();
    if !enabled || trimmed.is_empty() {
        return false;
    }
    if intent == ProcessingIntent::Assistant && !long_enough_for_correction(trimmed) {
        log::info!(
            "LLM correction skipped for short text (len <= {})",
            MIN_CORRECTION_CHARS
        );
        return false;
    }
    true
}

/// The caller selects the endpoint and decides whether to run correction.
/// Translation must never inherit the dictation dictionary or recent text.
pub struct CorrectionRequest<'a> {
    pub text: &'a str,
    prompt: &'a str,
    dictionary: &'a str,
    history: Option<Vec<String>>,
    options: PromptBuildOptions,
    pub timeout: std::time::Duration,
}

impl<'a> CorrectionRequest<'a> {
    pub fn with_history(
        settings: &'a AppSettings,
        text: &'a str,
        intent: ProcessingIntent,
        recent: impl FnOnce(u32) -> Vec<String>,
    ) -> Self {
        let text = text.trim();
        let (prompt, dictionary, history, options) = match intent {
            ProcessingIntent::Assistant => (
                settings.llm_prompt_template.as_str(),
                settings.dictionary_text.as_str(),
                settings
                    .enable_llm_history_context
                    .then(|| recent(LLM_HISTORY_LIMIT)),
                PromptBuildOptions::default(),
            ),
            ProcessingIntent::TranslateEn => (
                settings.translation_prompt_template.as_str(),
                "",
                None,
                PromptBuildOptions {
                    append_dictionary_if_missing: false,
                    append_history_if_missing: false,
                },
            ),
        };
        Self {
            text,
            prompt,
            dictionary,
            history,
            options,
            timeout: correction_timeout_for_text(text),
        }
    }

    pub async fn send(
        &self,
        client: &LLMClient,
    ) -> Result<Result<String, crate::llm::LLMError>, tokio::time::error::Elapsed> {
        tokio::time::timeout(
            self.timeout,
            client.correct(
                self.text,
                self.prompt,
                self.dictionary,
                self.history.as_deref(),
                self.options,
            ),
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn correction_and_translation_share_limits_but_keep_context_separate() {
        let mut settings = AppSettings {
            llm_prompt_template: "纠错".into(),
            translation_prompt_template: "翻译".into(),
            dictionary_text: "词条".into(),
            enable_llm_history_context: false,
            ..Default::default()
        };
        let text = format!(" {} ", "词".repeat(120));
        let assistant =
            CorrectionRequest::with_history(&settings, &text, ProcessingIntent::Assistant, |_| {
                panic!("history disabled")
            });
        assert_eq!((assistant.prompt, assistant.dictionary), ("纠错", "词条"));
        assert!(assistant.options.append_dictionary_if_missing);
        assert!(assistant.options.append_history_if_missing);
        assert!(assistant.history.is_none());
        assert_eq!(assistant.text, text.trim());
        assert_eq!(assistant.timeout.as_secs(), 10);

        settings.enable_llm_history_context = true;
        let translation = CorrectionRequest::with_history(
            &settings,
            &text,
            ProcessingIntent::TranslateEn,
            |_| panic!("history disabled"),
        );
        assert_eq!((translation.prompt, translation.dictionary), ("翻译", ""));
        assert!(!translation.options.append_dictionary_if_missing);
        assert!(!translation.options.append_history_if_missing);
        assert!(translation.history.is_none());
        assert_eq!(translation.text, text.trim());
        assert_eq!(translation.timeout.as_secs(), 10);
    }
}
