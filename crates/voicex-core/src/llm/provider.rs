//! LLM Provider trait and implementations

use super::config::{LLMConfig, LLMProviderType, is_official_openai_base_url};
use super::reasoning;
use serde::Serialize;
use serde_json::Value;

/// Message structure for chat completions
#[derive(Debug, Clone, Serialize)]
pub struct Message {
    pub role: String,
    pub content: String,
}

/// Trait for LLM provider implementations
pub trait LLMProvider: Send + Sync {
    /// Build the request body for the provider
    fn build_chat_request(&self, messages: Vec<Message>, config: &LLMConfig) -> Value;

    /// Build a Responses API request body for the provider.
    fn build_responses_request(
        &self,
        instructions: &str,
        input_text: &str,
        config: &LLMConfig,
    ) -> Value {
        responses_body(instructions, input_text, config)
    }

    /// Get the display name for logging
    fn name(&self) -> &'static str;
}

/// Create the appropriate provider based on config
pub fn create_provider(provider_type: &LLMProviderType) -> Box<dyn LLMProvider> {
    match provider_type {
        LLMProviderType::Volcengine => Box::new(VolcengineProvider),
        LLMProviderType::Openai => Box::new(OpenAIProvider),
        LLMProviderType::Qwen => Box::new(QwenProvider),
        LLMProviderType::Deepseek => Box::new(DeepSeekProvider),
        LLMProviderType::Gemini => Box::new(GeminiProvider),
        LLMProviderType::Anthropic => Box::new(AnthropicProvider),
        LLMProviderType::Custom => Box::new(CustomProvider),
    }
}

/// Create the appropriate provider for a full [`LLMConfig`], routing custom
/// endpoints configured with Gemini native mode to [`GeminiProvider`].
pub fn create_provider_for_config(config: &LLMConfig) -> Box<dyn LLMProvider> {
    if config.is_gemini_protocol() {
        Box::new(GeminiProvider)
    } else {
        create_provider(&config.provider_type)
    }
}

/// Put the reasoning fields `config` resolves to into `target`: the request
/// body, or Gemini's `generation_config`.
fn insert_reasoning_fields(target: &mut Value, config: &LLMConfig) {
    if let Some(object) = target.as_object_mut() {
        object.extend(reasoning::plan(config).fields);
    }
}

fn openai_compatible_chat_request(messages: Vec<Message>, config: &LLMConfig) -> Value {
    // No output cap: thinking and long translations need the model's own budget.
    let mut req = serde_json::json!({
        "model": config.model_name,
        "messages": messages,
        "temperature": 0.2
    });
    insert_reasoning_fields(&mut req, config);
    req
}

fn responses_body(instructions: &str, input_text: &str, config: &LLMConfig) -> Value {
    serde_json::json!({
        "model": config.model_name,
        "instructions": instructions,
        "input": [{
            "role": "user",
            "content": [{
                "type": "input_text",
                "text": input_text
            }]
        }],
        "stream": true
    })
}

// =============================================================================
// Volcengine Provider (Doubao)
// =============================================================================

pub struct VolcengineProvider;

impl LLMProvider for VolcengineProvider {
    fn build_chat_request(&self, messages: Vec<Message>, config: &LLMConfig) -> Value {
        openai_compatible_chat_request(messages, config)
    }

    fn name(&self) -> &'static str {
        "Volcengine"
    }
}

// =============================================================================
// OpenAI Provider
// =============================================================================

pub struct OpenAIProvider;

impl LLMProvider for OpenAIProvider {
    fn build_chat_request(&self, messages: Vec<Message>, config: &LLMConfig) -> Value {
        let mut req = serde_json::json!({
            "model": config.model_name,
            "messages": messages
        });
        insert_reasoning_fields(&mut req, config);
        if let Some(tier) = config
            .openai_service_tier
            .filter(|_| is_official_openai_base_url(&config.base_url))
        {
            req["service_tier"] = serde_json::json!(tier);
        }
        req
    }

    fn name(&self) -> &'static str {
        "OpenAI"
    }
}

// =============================================================================
// Qwen Provider (Alibaba Cloud DashScope)
// =============================================================================

pub struct QwenProvider;

impl LLMProvider for QwenProvider {
    fn build_chat_request(&self, messages: Vec<Message>, config: &LLMConfig) -> Value {
        openai_compatible_chat_request(messages, config)
    }

    fn name(&self) -> &'static str {
        "Qwen"
    }
}

// =============================================================================
// DeepSeek and Custom Providers (OpenAI-compatible)
// =============================================================================

pub struct DeepSeekProvider;

impl LLMProvider for DeepSeekProvider {
    fn build_chat_request(&self, messages: Vec<Message>, config: &LLMConfig) -> Value {
        openai_compatible_chat_request(messages, config)
    }

    fn name(&self) -> &'static str {
        "DeepSeek"
    }
}

pub struct CustomProvider;

impl LLMProvider for CustomProvider {
    fn build_chat_request(&self, messages: Vec<Message>, config: &LLMConfig) -> Value {
        openai_compatible_chat_request(messages, config)
    }

    fn build_responses_request(
        &self,
        instructions: &str,
        input_text: &str,
        config: &LLMConfig,
    ) -> Value {
        let mut req = responses_body(instructions, input_text, config);
        req["temperature"] = serde_json::json!(0.2);
        insert_reasoning_fields(&mut req, config);
        req
    }

    fn name(&self) -> &'static str {
        "Custom"
    }
}

// =============================================================================
// Gemini Provider (Google Generative AI)
// =============================================================================

pub struct GeminiProvider;

impl LLMProvider for GeminiProvider {
    fn build_chat_request(&self, messages: Vec<Message>, config: &LLMConfig) -> Value {
        let mut system_instruction: Option<Value> = None;
        let mut contents: Vec<Value> = Vec::new();

        for msg in messages {
            if msg.role == "system" {
                system_instruction = Some(serde_json::json!({
                    "parts": [{ "text": msg.content }]
                }));
            } else {
                let role = if msg.role == "assistant" {
                    "model"
                } else {
                    "user"
                };
                contents.push(serde_json::json!({
                    "role": role,
                    "parts": [{ "text": msg.content }]
                }));
            }
        }

        let mut generation_config = serde_json::json!({});
        if let Some(temperature) = crate::gemini::temperature(&config.model_name) {
            generation_config["temperature"] = temperature.into();
        }
        insert_reasoning_fields(&mut generation_config, config);

        let mut req = serde_json::json!({
            "contents": contents,
            "generation_config": generation_config
        });

        if let Some(sys) = system_instruction {
            if let Some(obj) = req.as_object_mut() {
                obj.insert("system_instruction".to_string(), sys);
            }
        }

        req
    }

    fn name(&self) -> &'static str {
        "Gemini"
    }
}

// =============================================================================
// Anthropic Provider (native Messages API)
// =============================================================================

/// The Messages API has no "no cap": `max_tokens` is required, and thinking
/// counts toward it. This is what llm-bench sends: far above a correction or
/// a 5000-character translation, within every current Claude model's limit,
/// and small enough for a request that is not streamed.
pub const ANTHROPIC_MAX_TOKENS: u32 = 16000;

pub struct AnthropicProvider;

impl LLMProvider for AnthropicProvider {
    fn build_chat_request(&self, messages: Vec<Message>, config: &LLMConfig) -> Value {
        // No sampling parameters: current Claude models answer a non-default
        // temperature with a 400.
        let (system, turns): (Vec<Message>, Vec<Message>) =
            messages.into_iter().partition(|msg| msg.role == "system");
        let mut req = serde_json::json!({
            "model": config.model_name,
            "max_tokens": ANTHROPIC_MAX_TOKENS,
            "messages": turns
        });
        let system = system
            .into_iter()
            .map(|msg| msg.content)
            .collect::<Vec<_>>()
            .join("\n\n");
        if !system.is_empty() {
            req["system"] = system.into();
        }
        insert_reasoning_fields(&mut req, config);
        req
    }

    fn name(&self) -> &'static str {
        "Anthropic"
    }
}

#[cfg(test)]
mod tests {
    use super::super::config::LLMApiMode;
    use super::super::reasoning::ReasoningChoice;
    use super::*;

    fn config_for(provider_type: LLMProviderType, reasoning: ReasoningChoice) -> LLMConfig {
        LLMConfig {
            provider_type,
            base_url: "https://example.test/v1".to_string(),
            api_key: "k".to_string(),
            model_name: "m".to_string(),
            api_mode: LLMApiMode::ChatCompletions,
            reasoning,
            openai_service_tier: None,
            extra_body: None,
        }
    }

    fn effort(value: &str) -> ReasoningChoice {
        ReasoningChoice::Effort(value.to_string())
    }

    fn user_message() -> Vec<Message> {
        vec![Message {
            role: "user".to_string(),
            content: "hi".to_string(),
        }]
    }

    #[test]
    fn chat_sampling_depends_on_provider_even_with_server_default_reasoning() {
        use LLMProviderType::*;
        for provider in [Volcengine, Qwen, Deepseek, Custom, Openai] {
            let builder = create_provider(&provider);
            let config = config_for(provider, ReasoningChoice::ServerDefault);
            let mut expected = serde_json::json!({
                "model": "m",
                "messages": [{"role": "user", "content": "hi"}]
            });
            if config.provider_type != Openai {
                expected["temperature"] = serde_json::json!(0.2);
            }
            assert_eq!(
                builder.build_chat_request(user_message(), &config),
                expected,
                "{}",
                builder.name()
            );
        }
    }

    #[test]
    fn openai_service_tier_only_reaches_official_chat_requests() {
        use crate::llm::{AppSettings, dictation::build_llm_config_from_settings};

        let settings: AppSettings =
            serde_json::from_str(r#"{"llmProviderType":"openai","llmOpenaiServiceTier":"fast"}"#)
                .unwrap();
        let mut config = build_llm_config_from_settings(&settings);
        for url in ["https://api.openai.com/v1", "https://eu.api.openai.com/v1/"] {
            config.base_url = url.into();
            let request = OpenAIProvider.build_chat_request(user_message(), &config);
            assert_eq!(request["service_tier"], "fast");
        }
        config.base_url = "https://api.openai.com.example/v1".into();
        let request = OpenAIProvider.build_chat_request(user_message(), &config);
        assert!(request.get("service_tier").is_none());
    }

    #[test]
    fn test_gemini_provider_build_chat_request() {
        let provider = GeminiProvider;
        let mut config = config_for(LLMProviderType::Gemini, ReasoningChoice::Lowest);
        config.model_name = "gemini-3.5-flash-lite".to_string();

        let messages = vec![
            Message {
                role: "system".to_string(),
                content: "System prompt".to_string(),
            },
            Message {
                role: "user".to_string(),
                content: "User message".to_string(),
            },
        ];

        let req = provider.build_chat_request(messages, &config);
        assert_eq!(
            req["system_instruction"]["parts"][0]["text"],
            "System prompt"
        );
        assert_eq!(req["contents"][0]["role"], "user");
        assert_eq!(req["contents"][0]["parts"][0]["text"], "User message");
        assert!(req["generation_config"]["thinkingConfig"].is_null());
        assert_eq!(provider.name(), "Gemini");
    }

    #[test]
    fn gemini_thinking_goes_into_the_generation_config() {
        let mut config = config_for(LLMProviderType::Gemini, ReasoningChoice::Lowest);
        config.model_name = "gemini-3.8-flash".to_string();
        let req = GeminiProvider.build_chat_request(user_message(), &config);
        assert_eq!(
            req["generation_config"]["thinkingConfig"]["thinkingLevel"],
            "LOW"
        );
        assert!(req.get("thinkingConfig").is_none());
        assert!(req["generation_config"].get("maxOutputTokens").is_none());
    }

    #[test]
    fn helium_defaults_to_minimal_and_respects_reasoning_overrides() {
        for model in ["gemini-helium", "gemini-4-helium"] {
            for (choice, level) in [
                (ReasoningChoice::Lowest, Some("MINIMAL")),
                (effort("xhigh"), Some("XHIGH")),
                (ReasoningChoice::ServerDefault, None),
            ] {
                let mut config = config_for(LLMProviderType::Gemini, choice);
                config.model_name = model.into();
                let request = GeminiProvider.build_chat_request(user_message(), &config);
                let expected = level.map(|level| serde_json::json!({"thinkingLevel": level}));
                assert_eq!(
                    request["generation_config"].get("thinkingConfig"),
                    expected.as_ref(),
                    "{model}"
                );
            }
        }
    }

    #[test]
    fn gemini_request_omits_sampling_and_uses_model_specific_thinking() {
        let mut config = config_for(LLMProviderType::Gemini, ReasoningChoice::Lowest);
        for (model, thinking) in [
            (
                "gemini-3.8-flash",
                serde_json::json!({"thinkingLevel":"LOW"}),
            ),
            (
                "gemini-3.7-flash",
                serde_json::json!({"thinkingLevel":"LOW"}),
            ),
            (
                "gemini-3.5-flash",
                serde_json::json!({"thinkingLevel":"MINIMAL"}),
            ),
            ("gemini-3.5-flash-lite", Value::Null),
            ("gemini-4-flash", Value::Null),
        ] {
            config.model_name = model.into();
            let request = GeminiProvider.build_chat_request(user_message(), &config);
            let generation = &request["generation_config"];
            for field in ["temperature", "topP", "topK", "top_p", "top_k"] {
                assert!(generation.get(field).is_none(), "{model} {field}");
            }
            assert_eq!(generation["thinkingConfig"], thinking, "{model}");
            if thinking.is_null() {
                assert!(generation.get("thinkingConfig").is_none(), "{model}");
            }
        }
        for (model, budget) in [("gemini-2.5-pro", 128), ("gemini-2.5-flash", 0)] {
            config.model_name = model.into();
            let request = GeminiProvider.build_chat_request(user_message(), &config);
            assert_eq!(request["generation_config"]["temperature"], 0.2);
            assert_eq!(
                request["generation_config"]["thinkingConfig"],
                serde_json::json!({"thinkingBudget": budget})
            );
        }
        config.model_name = "gemini-2.0-flash".into();
        let request = GeminiProvider.build_chat_request(user_message(), &config);
        assert_eq!(request["generation_config"]["temperature"], 0.2);
        assert!(request["generation_config"].get("thinkingConfig").is_none());
    }

    #[test]
    fn test_create_gemini_provider() {
        let provider = create_provider(&LLMProviderType::Gemini);
        assert_eq!(provider.name(), "Gemini");
    }

    #[test]
    fn volcengine_turns_thinking_off_unless_an_effort_is_chosen() {
        let lowest = VolcengineProvider.build_chat_request(
            user_message(),
            &config_for(LLMProviderType::Volcengine, ReasoningChoice::Lowest),
        );
        assert_eq!(lowest["thinking"]["type"], "disabled");
        assert!(lowest.get("reasoning_effort").is_none());

        let chosen = VolcengineProvider.build_chat_request(
            user_message(),
            &config_for(LLMProviderType::Volcengine, effort("medium")),
        );
        assert_eq!(chosen["reasoning_effort"], "medium");
        assert!(chosen.get("thinking").is_none());
    }

    #[test]
    fn openai_chat_request_sends_no_output_cap_and_the_models_own_floor() {
        let mut config = config_for(LLMProviderType::Openai, ReasoningChoice::Lowest);
        config.model_name = "gpt-5.6-luna".to_string();
        let lowest = OpenAIProvider.build_chat_request(user_message(), &config);
        assert!(lowest.get("max_completion_tokens").is_none());
        assert_eq!(lowest["reasoning_effort"], "none");

        for model in [
            "gpt-6-astra",
            "gpt-6.1-sol",
            "gpt-6.1-sol-2026-10-01",
            "gpt-6.2-astra",
            "gpt-6.2-sol",
        ] {
            config.model_name = model.to_string();
            let request = OpenAIProvider.build_chat_request(user_message(), &config);
            assert_eq!(request["reasoning_effort"], "low", "{model}");
        }

        config.model_name = "gpt-4.1-mini".to_string();
        let plain = OpenAIProvider.build_chat_request(user_message(), &config);
        assert!(plain.get("reasoning_effort").is_none());
    }

    #[test]
    fn custom_chat_request_sends_no_output_cap_and_nothing_to_an_unknown_host() {
        let quiet = CustomProvider.build_chat_request(
            user_message(),
            &config_for(LLMProviderType::Custom, ReasoningChoice::Lowest),
        );
        assert!(quiet.get("max_tokens").is_none());
        assert!(quiet.get("max_completion_tokens").is_none());
        assert!(quiet.get("reasoning_effort").is_none());

        let none = CustomProvider.build_chat_request(
            user_message(),
            &config_for(LLMProviderType::Custom, effort("none")),
        );
        assert_eq!(none["reasoning_effort"], "none");
    }

    #[test]
    fn custom_chat_request_uses_the_hosts_own_spelling() {
        let mut config = config_for(LLMProviderType::Custom, ReasoningChoice::Lowest);
        config.base_url = "https://api.deepseek.com".to_string();
        let req = CustomProvider.build_chat_request(user_message(), &config);
        assert_eq!(req["thinking"]["type"], "disabled");

        config.reasoning = ReasoningChoice::ServerDefault;
        let silent = CustomProvider.build_chat_request(user_message(), &config);
        assert!(silent.get("thinking").is_none());
        assert!(silent.get("reasoning_effort").is_none());
    }

    #[test]
    fn custom_responses_request_nests_the_effort_and_sends_no_output_cap() {
        let mut config = config_for(LLMProviderType::Custom, effort("low"));
        config.api_mode = LLMApiMode::Responses;
        let req = CustomProvider.build_responses_request("sys", "hi", &config);
        assert_eq!(req["reasoning"]["effort"], "low");
        assert!(req.get("reasoning_effort").is_none());
        assert!(req.get("max_output_tokens").is_none());

        config.reasoning = ReasoningChoice::ServerDefault;
        let quiet = CustomProvider.build_responses_request("sys", "hi", &config);
        assert_eq!(
            quiet,
            serde_json::json!({
                "model": "m",
                "instructions": "sys",
                "input": [{"role": "user", "content": [{"type": "input_text", "text": "hi"}]}],
                "temperature": 0.2,
                "stream": true
            })
        );
    }

    #[test]
    fn anthropic_request_is_native_messages_with_the_models_floor() {
        let mut config = config_for(LLMProviderType::Anthropic, ReasoningChoice::Lowest);
        config.model_name = "claude-haiku-5-5".to_string();
        let messages = vec![
            Message {
                role: "system".to_string(),
                content: "sys".to_string(),
            },
            Message {
                role: "user".to_string(),
                content: "hi".to_string(),
            },
        ];
        let req = AnthropicProvider.build_chat_request(messages, &config);
        assert_eq!(req["system"], "sys");
        assert_eq!(
            req["messages"],
            serde_json::json!([{ "role": "user", "content": "hi" }])
        );
        assert_eq!(req["max_tokens"], ANTHROPIC_MAX_TOKENS);
        assert_eq!(req["thinking"], serde_json::json!({ "type": "disabled" }));
        for field in [
            "temperature",
            "top_p",
            "top_k",
            "reasoning_effort",
            "output_config",
        ] {
            assert!(req.get(field).is_none(), "{field}");
        }

        config.model_name = "claude-opus-5-5".to_string();
        let opus = AnthropicProvider.build_chat_request(user_message(), &config);
        assert_eq!(
            opus["output_config"],
            serde_json::json!({ "effort": "low" })
        );
        assert!(opus.get("thinking").is_none());
        assert!(opus.get("system").is_none());
    }

    #[test]
    fn qwen_turns_thinking_off_and_sends_no_cap() {
        let qwen = QwenProvider.build_chat_request(
            user_message(),
            &config_for(LLMProviderType::Qwen, ReasoningChoice::Lowest),
        );
        assert!(qwen.get("max_tokens").is_none());
        assert_eq!(qwen["enable_thinking"], false);
    }
}
