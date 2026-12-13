use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelDefaults {
    volcengine_default_model: String,
    volcengine_retired_default_model: String,
    openai_base_url: String,
    openai_default_model: String,
    qwen_default_model: String,
    deepseek_base_url: String,
    deepseek_default_model: String,
    gemini_base_url: String,
    gemini_default_model: String,
    openai_previous_default_models: Vec<String>,
}

fn model_defaults() -> &'static ModelDefaults {
    static DEFAULTS: OnceLock<ModelDefaults> = OnceLock::new();
    DEFAULTS.get_or_init(|| {
        serde_json::from_str(include_str!("../../../../src/shared/llmModels.json"))
            .expect("bundled LLM model defaults must be valid")
    })
}

pub fn default_volcengine_model() -> &'static str {
    &model_defaults().volcengine_default_model
}

/// Only the exact former bundled default is eligible; deployment IDs stay intact.
pub fn replacement_for_retired_volcengine_default(model: &str) -> Option<&'static str> {
    (model == model_defaults().volcengine_retired_default_model).then(default_volcengine_model)
}

pub fn default_openai_model() -> &'static str {
    &model_defaults().openai_default_model
}

pub fn default_openai_base_url() -> &'static str {
    &model_defaults().openai_base_url
}

pub fn default_qwen_model() -> &'static str {
    &model_defaults().qwen_default_model
}

pub fn default_deepseek_base_url() -> &'static str {
    &model_defaults().deepseek_base_url
}

pub fn default_deepseek_model() -> &'static str {
    &model_defaults().deepseek_default_model
}

pub fn default_gemini_base_url() -> &'static str {
    &model_defaults().gemini_base_url
}

pub fn default_gemini_model() -> &'static str {
    &model_defaults().gemini_default_model
}

pub fn is_official_gemini_base_url(base_url: &str) -> bool {
    let base_url = base_url.trim().trim_end_matches('/');
    let official = default_gemini_base_url().trim_end_matches('/');
    base_url == official
        || base_url == format!("{official}/v1beta")
        || base_url == format!("{official}/v1")
        || base_url == format!("{official}/v1alpha")
}

pub fn replacement_for_previous_openai_default(model: &str) -> Option<&'static str> {
    model_defaults()
        .openai_previous_default_models
        .iter()
        .any(|previous| previous == model)
        .then(default_openai_model)
}
/// API protocol mode for OpenAI-compatible and custom endpoints.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum LLMApiMode {
    #[default]
    ChatCompletions,
    Responses,
    Gemini,
}

impl LLMApiMode {
    pub fn from_str(s: &str) -> Self {
        match s {
            "responses" => Self::Responses,
            "gemini" => Self::Gemini,
            _ => Self::ChatCompletions,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ChatCompletions => "chat_completions",
            Self::Responses => "responses",
            Self::Gemini => "gemini",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OpenAiServiceTier {
    #[default]
    Default,
    Fast,
}
