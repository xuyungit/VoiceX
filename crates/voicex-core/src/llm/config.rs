use super::reasoning::ReasoningChoice;
pub use crate::settings::llm::*;
use serde::{Deserialize, Serialize};

/// LLM service configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LLMConfig {
    pub provider_type: LLMProviderType,
    pub base_url: String,
    pub api_key: String,
    pub model_name: String,
    pub api_mode: LLMApiMode,
    /// How much the model may think. The default asks for the lowest this
    /// endpoint accepts, which `reasoning::plan` spells per vendor.
    pub reasoning: ReasoningChoice,
    /// Service tier for the official OpenAI API.
    pub openai_service_tier: Option<OpenAiServiceTier>,
    /// Extra JSON object merged into every request body, the way llm-bench's
    /// `[provider.extra]` works. This is how endpoint-specific thinking knobs
    /// reach the wire (`enable_thinking: false` on DashScope,
    /// `thinking: {"type": "disabled"}` on DeepSeek, ...). Keys here override
    /// the fields the provider builds.
    pub extra_body: Option<String>,
}

impl Default for LLMConfig {
    fn default() -> Self {
        Self {
            provider_type: LLMProviderType::default(),
            base_url: "https://ark.cn-beijing.volces.com/api/v3".to_string(),
            api_key: String::new(),
            model_name: default_volcengine_model().to_string(),
            api_mode: LLMApiMode::default(),
            reasoning: ReasoningChoice::default(),
            openai_service_tier: None,
            extra_body: None,
        }
    }
}

impl LLMConfig {
    pub fn is_gemini_protocol(&self) -> bool {
        self.provider_type == LLMProviderType::Gemini
            || (self.provider_type == LLMProviderType::Custom
                && self.api_mode == LLMApiMode::Gemini)
    }

    pub fn is_valid(&self) -> bool {
        !self.api_key.trim().is_empty()
    }

    pub fn missing_request_fields(&self) -> Vec<&'static str> {
        let mut fields = Vec::new();
        if self.base_url.trim().is_empty() {
            fields.push("base URL");
        }
        if self.api_key.trim().is_empty() {
            fields.push("API key");
        }
        if self.model_name.trim().is_empty() {
            fields.push("model name");
        }
        fields
    }
}
