//! LLM correction module

use crate::commands::settings::{AppSettings, CustomLlmEndpoint};
use crate::state::ProcessingIntent;
pub(crate) mod catalog;
mod client;
mod config;
pub mod dictation;
mod probe;
mod provider;
pub(crate) mod provider_test;
pub mod reasoning;
mod timeout;
pub mod warm;

pub use client::{gemini_models_url, LLMClient, LLMError, LlmUsage, PromptBuildOptions};
pub(crate) use client::{anthropic_api_url, ANTHROPIC_VERSION};
pub use config::{LLMApiMode, LLMConfig, LLMProviderType};
pub use config::{default_volcengine_model, replacement_for_retired_volcengine_default};
pub use config::{
    default_openai_base_url, default_openai_model, is_official_openai_base_url,
    replacement_for_previous_openai_default, OpenAiServiceTier,
};
pub use config::default_qwen_model;
pub use config::{default_deepseek_base_url, default_deepseek_model};
pub use config::{default_gemini_base_url, default_gemini_model, is_official_gemini_base_url};
pub use provider::{create_provider, create_provider_for_config, LLMProvider, Message};
pub use reasoning::ReasoningChoice;
pub use dictation::{
    build_llm_config_for_key, build_llm_config_from_settings, settings_for_llm_key,
    validate_llm_provider_key,
};
pub use timeout::correction_timeout_for_text;

#[cfg(test)]
mod transport_tests {
    #[test]
    fn disconnect_before_response_headers_is_retryable() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let worker = std::thread::spawn(move || {
            let (connection, _) = listener.accept().unwrap();
            drop(connection);
        });
        let error = tauri::async_runtime::block_on(async {
            reqwest::Client::builder()
                .no_proxy()
                .build()
                .unwrap()
                .post(format!("http://{address}/v1/chat/completions"))
                .body("{}")
                .send()
                .await
                .unwrap_err()
        });
        worker.join().unwrap();
        assert!(super::LLMError::HttpError(error).is_retryable());
    }
}
