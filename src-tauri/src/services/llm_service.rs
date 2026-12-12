use crate::{
    commands::settings::AppSettings,
    llm::{
        correction_timeout_for_text, LLMApiMode, LLMClient, LLMConfig, LLMProviderType,
        PromptBuildOptions, ReasoningChoice,
    },
    services::history_service::HistoryService,
    state::ProcessingIntent,
};
use std::sync::Arc;

/// One dictation's LLM request, using the settings selected at handoff.
pub struct LlmService {
    settings: Arc<AppSettings>,
    intent: ProcessingIntent,
}

const LLM_HISTORY_LIMIT: u32 = 5;
const MIN_CORRECTION_CHARS: usize = 5;

/// `tts_llm_provider_key` value meaning "whatever the LLM page has active".
pub const LLM_PROVIDER_FOLLOW: &str = "follow";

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
    crate::commands::settings::apply_llm_provider_selection(&mut selected, key);
    std::borrow::Cow::Owned(selected)
}

/// The LLM configuration a dictation may call with these settings, or `None`
/// when neither correction nor translation can run. Decides whether a
/// recording warms a connection to the LLM host ([`crate::llm::warm`]).
pub fn dictation_llm_config(settings: &AppSettings) -> Option<LLMConfig> {
    if !settings.enable_llm_correction && !settings.translation_enabled {
        return None;
    }
    let config = build_llm_config_from_settings(settings);
    config.is_valid().then_some(config)
}

pub fn build_llm_config_for_key(settings: &AppSettings, key: &str) -> LLMConfig {
    build_llm_config_from_settings(&settings_for_llm_key(settings, key))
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
            let endpoint = crate::commands::settings::active_custom_endpoint(settings);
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

#[derive(Debug, Clone)]
pub struct LlmCorrectionResult {
    pub text: String,
    pub invoked: bool,
    pub changed: bool,
}

/// The caller selects the endpoint and decides whether to run correction.
/// Translation must never inherit the dictation dictionary or recent text.
pub(crate) struct CorrectionRequest<'a> {
    text: &'a str,
    prompt: &'a str,
    dictionary: &'a str,
    history: Option<Vec<String>>,
    options: PromptBuildOptions,
    pub(crate) timeout: std::time::Duration,
}

impl<'a> CorrectionRequest<'a> {
    pub(crate) fn new(settings: &'a AppSettings, text: &'a str, intent: ProcessingIntent) -> Self {
        let text = text.trim();
        let (prompt, dictionary, history, options) = match intent {
            ProcessingIntent::Assistant => (
                settings.llm_prompt_template.as_str(),
                settings.dictionary_text.as_str(),
                settings.enable_llm_history_context.then(|| {
                    HistoryService::new().get_recent_history(LLM_HISTORY_LIMIT)
                }),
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

    pub(crate) async fn send(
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

impl LlmService {
    pub fn for_dictation(
        settings: Arc<AppSettings>,
        text: &str,
        intent: ProcessingIntent,
    ) -> Option<Self> {
        let enabled = match intent {
            ProcessingIntent::Assistant => settings.enable_llm_correction,
            ProcessingIntent::TranslateEn => settings.translation_enabled,
        };
        let trimmed = text.trim();
        if !enabled || trimmed.is_empty() {
            return None;
        }
        if intent == ProcessingIntent::Assistant && trimmed.chars().count() <= MIN_CORRECTION_CHARS {
            log::info!(
                "LLM correction skipped for short text (len <= {})",
                MIN_CORRECTION_CHARS
            );
            return None;
        }
        Some(Self { settings, intent })
    }

    pub async fn correct(&self, text: &str) -> LlmCorrectionResult {
        let intent = self.intent;
        let client = LLMClient::with_http(
            build_llm_config_from_settings(&self.settings),
            crate::llm::warm::session_client(),
        );
        let request = CorrectionRequest::new(&self.settings, text, intent);
        let started_at = std::time::Instant::now();
        let input_chars = request.text.chars().count();
        let result = request.send(&client).await;
        let elapsed_ms = started_at.elapsed().as_millis();
        match result {
            Ok(Ok(corrected)) => {
                let changed = corrected.trim() != request.text;
                log::info!(
                    "LLM correction done intent={:?} elapsed={}ms input_chars={} output_chars={} changed={}",
                    intent,
                    elapsed_ms,
                    input_chars,
                    corrected.chars().count(),
                    changed
                );
                LlmCorrectionResult {
                    text: corrected,
                    invoked: true,
                    changed,
                }
            }
            Ok(Err(err)) => {
                log::warn!(
                    "LLM correction failed intent={:?} elapsed={}ms input_chars={}: {}",
                    intent,
                    elapsed_ms,
                    input_chars,
                    err
                );
                LlmCorrectionResult {
                    text: text.to_string(),
                    invoked: true,
                    changed: false,
                }
            }
            Err(_) => {
                log::warn!(
                    "LLM correction timed out intent={:?} after {}ms (limit={}s) input_chars={}; using original text",
                    intent,
                    elapsed_ms,
                    request.timeout.as_secs(),
                    input_chars
                );
                LlmCorrectionResult {
                    text: text.to_string(),
                    invoked: true,
                    changed: false,
                }
            }
        }
    }
}

#[cfg(test)]
mod llm_key_tests {
    use super::*;
    use crate::commands::settings::CustomLlmEndpoint;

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
        let assistant = CorrectionRequest::new(&settings, &text, ProcessingIntent::Assistant);
        assert_eq!((assistant.prompt, assistant.dictionary), ("纠错", "词条"));
        assert!(assistant.options.append_dictionary_if_missing);
        assert!(assistant.options.append_history_if_missing);
        assert!(assistant.history.is_none());
        assert_eq!(assistant.text, text.trim());
        assert_eq!(assistant.timeout.as_secs(), 10);

        settings.enable_llm_history_context = true;
        let translation = CorrectionRequest::new(&settings, &text, ProcessingIntent::TranslateEn);
        assert_eq!((translation.prompt, translation.dictionary), ("翻译", ""));
        assert!(!translation.options.append_dictionary_if_missing);
        assert!(!translation.options.append_history_if_missing);
        assert!(translation.history.is_none());
        assert_eq!(translation.text, text.trim());
        assert_eq!(translation.timeout.as_secs(), 10);
    }

    #[test]
    fn correction_uses_the_settings_selected_at_handoff() {
        use ProcessingIntent::{Assistant, TranslateEn};
        let mut settings = Arc::new(AppSettings {
            enable_llm_correction: true,
            translation_enabled: true,
            ..AppSettings::default()
        });
        let prepare = LlmService::for_dictation;
        assert!(prepare(settings.clone(), " 一二三四五 ", Assistant).is_none());
        assert!(prepare(settings.clone(), " ", TranslateEn).is_none());
        assert!(prepare(settings.clone(), "译", TranslateEn).is_some());
        let request = prepare(settings.clone(), " 一二三四五六 ", Assistant).unwrap();
        Arc::make_mut(&mut settings).enable_llm_correction = false;
        Arc::make_mut(&mut settings).translation_enabled = false;
        assert!(request.settings.enable_llm_correction);
        assert!(prepare(settings.clone(), "一二三四五六", Assistant).is_none());
        assert!(prepare(settings, "译", TranslateEn).is_none());
    }

    #[test]
    fn correction_translation_and_reading_share_the_volcengine_model() {
        let mut raw = serde_json::json!({"llmVolcengineModel":"doubao-seed-2-0-mini-260215"});
        assert!(crate::commands::settings::migrate_retired_volcengine_default(&mut raw));
        let settings: AppSettings = serde_json::from_value(raw).unwrap();
        assert_eq!(
            build_llm_config_from_settings(&settings).model_name,
            crate::llm::default_volcengine_model()
        );
        for key in ["", LLM_PROVIDER_FOLLOW, "volcengine"] {
            assert_eq!(
                build_llm_config_for_key(&settings, key).model_name,
                crate::llm::default_volcengine_model()
            );
        }
        for model in ["ep-custom-deployment", "", "  "] {
            let mut selected = settings.clone();
            selected.llm_volcengine_model = model.into();
            let config = build_llm_config_from_settings(&selected);
            assert_eq!(config.model_name, model);
            assert_eq!(
                config.missing_request_fields().contains(&"model name"),
                model.trim().is_empty()
            );
        }
    }

    fn settings_with_two_providers() -> AppSettings {
        let mut settings = AppSettings::default();
        settings.llm_provider_type = "volcengine".to_string();
        settings.llm_volcengine_api_key = "volc-key".to_string();
        settings.llm_volcengine_model = "doubao".to_string();
        settings.llm_openai_api_key = "openai-key".to_string();
        settings.llm_openai_model = "gpt-x".to_string();
        settings.llm_custom_endpoints.push(CustomLlmEndpoint {
            id: "ep1".to_string(),
            name: "Mine".to_string(),
            base_url: "http://localhost:1".to_string(),
            api_key: "custom-key".to_string(),
            model: "local-model".to_string(),
            api_mode: "responses".to_string(),
            reasoning_effort: "  ".to_string(),
            extra_body: String::new(),
        });
        settings
    }

    #[test]
    fn a_blank_endpoint_asks_for_the_lowest_reasoning_and_no_extra_fields() {
        let config = build_llm_config_for_key(&settings_with_two_providers(), "custom:ep1");
        assert_eq!(config.reasoning, ReasoningChoice::Lowest);
        assert_eq!(config.extra_body, None);
    }

    #[test]
    fn every_provider_defaults_to_the_lowest_reasoning() {
        let settings = settings_with_two_providers();
        for key in [
            "volcengine", "openai", "qwen", "deepseek", "gemini", "anthropic", "custom:ep1",
        ] {
            assert_eq!(
                build_llm_config_for_key(&settings, key).reasoning,
                ReasoningChoice::Lowest,
                "{key}"
            );
        }
    }

    #[test]
    fn a_chosen_effort_and_the_server_default_survive_into_the_config() {
        let mut settings = settings_with_two_providers();
        settings.llm_provider_type = "openai".to_string();
        settings.llm_openai_reasoning_effort = Some("minimal".to_string());
        assert_eq!(
            build_llm_config_from_settings(&settings).reasoning,
            ReasoningChoice::Effort("minimal".to_string())
        );
        settings.llm_openai_reasoning_effort = Some("server_default".to_string());
        assert_eq!(
            build_llm_config_from_settings(&settings).reasoning,
            ReasoningChoice::ServerDefault
        );
    }

    #[test]
    fn follow_uses_the_llm_pages_active_provider() {
        let settings = settings_with_two_providers();
        for key in ["follow", "", "  "] {
            let config = build_llm_config_for_key(&settings, key);
            assert_eq!(config.provider_type, LLMProviderType::Volcengine, "key {key:?}");
            assert_eq!(config.api_key, "volc-key");
        }
    }

    #[test]
    fn a_provider_key_selects_that_provider_without_touching_the_original() {
        let settings = settings_with_two_providers();
        let config = build_llm_config_for_key(&settings, "openai");
        assert_eq!(config.provider_type, LLMProviderType::Openai);
        assert_eq!(config.api_key, "openai-key");
        assert_eq!(config.model_name, "gpt-x");
        assert_eq!(
            settings.llm_provider_type, "volcengine",
            "the LLM page's own selection is not what the reading feature picked"
        );
    }

    #[test]
    fn deepseek_uses_its_own_credentials_request_policy_and_history_label() {
        let mut settings = settings_with_two_providers();
        settings.llm_deepseek_api_key = "deepseek-key".to_string();
        let config = build_llm_config_for_key(&settings, "deepseek");
        assert_eq!(config.provider_type, LLMProviderType::Deepseek);
        assert_eq!(config.base_url, "https://api.deepseek.com");
        assert_eq!(config.api_key, "deepseek-key");
        assert_eq!(config.model_name, "deepseek-flash");
        assert_eq!(config.api_mode, LLMApiMode::ChatCompletions);
        let provider = crate::llm::create_provider(&config.provider_type);
        assert_eq!(provider.name(), "DeepSeek");
        let request = provider.build_chat_request(vec![], &config);
        assert_eq!(request["model"], "deepseek-flash");
        assert_eq!(request["thinking"]["type"], "disabled");
        assert!(request.get("reasoning_effort").is_none());
        assert!(request.get("max_tokens").is_none());
        assert_eq!(
            HistoryService::resolve_llm_model_name(&settings_for_llm_key(&settings, "deepseek"))
                .as_deref(),
            Some("DeepSeek / deepseek-flash")
        );
        assert_eq!(settings.llm_provider_type, "volcengine");
        settings.llm_provider_type = "deepseek".to_string();
        assert_eq!(
            build_llm_config_for_key(&settings, "follow").api_key,
            "deepseek-key"
        );
    }

    #[test]
    fn the_anthropic_key_selects_its_own_fields() {
        let mut settings = settings_with_two_providers();
        settings.llm_anthropic_api_key = "sk-ant-key".to_string();
        let config = build_llm_config_for_key(&settings, "anthropic");
        assert_eq!(config.provider_type, LLMProviderType::Anthropic);
        assert_eq!(config.base_url, "https://api.anthropic.com");
        assert_eq!(config.api_key, "sk-ant-key");
        assert_eq!(config.model_name, "claude-haiku-5-5");
    }

    #[test]
    fn a_custom_key_resolves_the_endpoint_and_its_api_mode() {
        let settings = settings_with_two_providers();
        let config = build_llm_config_for_key(&settings, "custom:ep1");
        assert_eq!(config.provider_type, LLMProviderType::Custom);
        assert_eq!(config.api_key, "custom-key");
        assert_eq!(config.model_name, "local-model");
        assert_eq!(config.api_mode, LLMApiMode::Responses);
        assert_eq!(
            HistoryService::resolve_llm_model_name(&settings_for_llm_key(&settings, "custom:ep1"))
                .as_deref(),
            Some("Mine / local-model"),
            "history names the provider the read actually used"
        );
    }

    #[test]
    fn a_provider_with_no_key_yields_an_invalid_config_rather_than_a_fallback() {
        // Visibility over concealment: the HUD reports "not configured"
        // instead of the read quietly using a different provider.
        let settings = settings_with_two_providers();
        let config = build_llm_config_for_key(&settings, "gemini");
        assert_eq!(config.provider_type, LLMProviderType::Gemini);
        assert!(!config.is_valid());
    }
}
