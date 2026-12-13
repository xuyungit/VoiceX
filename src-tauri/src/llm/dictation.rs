//! Provider selection and thresholds shared by both dictation hosts.
use super::{
    AppSettings, CustomLlmEndpoint, LLMApiMode, LLMConfig, LLMProviderType, ReasoningChoice,
};

pub const LLM_HISTORY_LIMIT: u32 = 5;
pub const MIN_CORRECTION_CHARS: usize = 5;

pub fn long_enough_for_correction(text: &str) -> bool {
    text.trim().chars().nth(MIN_CORRECTION_CHARS).is_some()
}

/// Resolve the active custom endpoint (selected one, else the first defined one).
pub fn active_custom_endpoint(settings: &AppSettings) -> Option<&CustomLlmEndpoint> {
    settings
        .llm_custom_endpoints
        .iter()
        .find(|endpoint| endpoint.id == settings.llm_active_custom_endpoint_id)
        .or_else(|| settings.llm_custom_endpoints.first())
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
