//! The form receives only the presence of a stored key. A blank edit never
//! moves a credential from one provider or custom destination to another.
use voicex_core::{
    gesture::ProcessingIntent,
    llm::{
        Failure, LLMApiMode, LLMProviderType, active_custom_endpoint,
        build_llm_config_from_settings,
    },
    settings::{AppSettings, CustomLlmEndpoint},
};

pub const PROVIDERS: [(&str, &str); 7] = [
    ("volcengine", "火山引擎"),
    ("openai", "OpenAI"),
    ("qwen", "千问"),
    ("deepseek", "DeepSeek"),
    ("gemini", "Gemini"),
    ("anthropic", "Anthropic"),
    ("custom", "自定义"),
];

pub struct Profile {
    pub url: String,
    pub model: String,
    pub mode: LLMApiMode,
    pub has_key: bool,
}
pub struct Preferences {
    pub profiles: Vec<Profile>,
    pub selected: usize,
    pub enabled: bool,
    pub translation: bool,
    pub translation_prompt: String,
    pub context: bool,
    pub prompt: String,
}
impl Preferences {
    pub fn configured(&self) -> bool {
        let p = &self.profiles[self.selected];
        (self.enabled || self.translation)
            && p.has_key
            && !p.model.trim().is_empty()
            && !p.url.trim().is_empty()
    }
}
impl From<&AppSettings> for Preferences {
    fn from(settings: &AppSettings) -> Self {
        let mut copy = settings.clone();
        let profiles = PROVIDERS
            .iter()
            .map(|(id, _)| {
                copy.llm_provider_type = id.to_string();
                let config = build_llm_config_from_settings(&copy);
                Profile {
                    has_key: config.is_valid(),
                    url: config.base_url,
                    model: config.model_name,
                    mode: config.api_mode,
                }
            })
            .collect();
        Self {
            profiles,
            selected: PROVIDERS
                .iter()
                .position(|(id, _)| *id == settings.llm_provider_type)
                .unwrap_or(0),
            enabled: settings.enable_llm_correction,
            translation: settings.translation_enabled,
            translation_prompt: settings.translation_prompt_template.clone(),
            context: settings.enable_llm_history_context,
            prompt: settings.llm_prompt_template.clone(),
        }
    }
}

#[derive(Clone)]
pub struct Change {
    pub selected: usize,
    pub enabled: bool,
    pub translation: bool,
    pub translation_prompt: String,
    pub context: bool,
    pub prompt: String,
    pub url: String,
    pub mode: LLMApiMode,
    pub model: String,
    pub key: String,
    pub forget_key: bool,
}
impl Change {
    pub fn apply(self, s: &mut AppSettings) -> Result<(), String> {
        let needs_model = self.enabled || self.translation;
        let provider = PROVIDERS[self.selected].0;
        let key = self.key.trim();
        let model = self.model.trim();
        let url = self.url.trim().trim_end_matches('/');
        let (target, secret) = match LLMProviderType::from_str(provider) {
            LLMProviderType::Volcengine => {
                (&mut s.llm_volcengine_model, &mut s.llm_volcengine_api_key)
            }
            LLMProviderType::Openai => (&mut s.llm_openai_model, &mut s.llm_openai_api_key),
            LLMProviderType::Qwen => (&mut s.llm_qwen_model, &mut s.llm_qwen_api_key),
            LLMProviderType::Deepseek => (&mut s.llm_deepseek_model, &mut s.llm_deepseek_api_key),
            LLMProviderType::Gemini => (&mut s.llm_gemini_model, &mut s.llm_gemini_api_key),
            LLMProviderType::Anthropic => {
                (&mut s.llm_anthropic_model, &mut s.llm_anthropic_api_key)
            }
            LLMProviderType::Custom => {
                if needs_model || !url.is_empty() {
                    voicex_core::llm::validate_endpoint(url).map_err(str::to_owned)?;
                }
                let id = active_custom_endpoint(s)
                    .map(|e| e.id.clone())
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                s.llm_active_custom_endpoint_id = id.clone();
                if s.llm_custom_endpoints.is_empty() {
                    s.llm_custom_endpoints.push(CustomLlmEndpoint {
                        id: id.clone(),
                        name: "Custom".into(),
                        base_url: String::new(),
                        api_key: String::new(),
                        model: String::new(),
                        api_mode: String::new(),
                        reasoning_effort: String::new(),
                        extra_body: String::new(),
                    });
                }
                let endpoint = s
                    .llm_custom_endpoints
                    .iter_mut()
                    .find(|e| e.id == id)
                    .unwrap();
                if url != endpoint.base_url.trim().trim_end_matches('/') {
                    endpoint.api_key.clear();
                }
                endpoint.base_url = url.into();
                endpoint.api_mode = self.mode.as_str().into();
                (&mut endpoint.model, &mut endpoint.api_key)
            }
        };
        if self.forget_key {
            secret.clear();
        } else if !key.is_empty() {
            *secret = key.into();
        }
        if needs_model && (model.is_empty() || secret.trim().is_empty()) {
            return Err("请填写模型 ID 和 API Key。修改自定义地址后需要重新填写密钥。".into());
        }
        if self.enabled && self.prompt.trim().is_empty() {
            return Err("请填写润色提示词，或恢复默认提示词。".into());
        }
        if self.translation && self.translation_prompt.trim().is_empty() {
            return Err("请填写翻译提示词，或恢复默认提示词。".into());
        }
        *target = model.into();
        s.translation_enabled = self.translation;
        s.translation_prompt_template = self.translation_prompt;
        s.llm_provider_type = provider.into();
        s.enable_llm_correction = self.enabled;
        s.enable_llm_history_context = self.context;
        s.llm_prompt_template = self.prompt;
        Ok(())
    }
}

pub fn notice(reason: Failure, intent: ProcessingIntent) -> String {
    let action = match intent {
        ProcessingIntent::Assistant => "润色",
        ProcessingIntent::TranslateEn => "翻译",
    };
    match reason {
        Failure::Timeout => format!("{action}超时"),
        Failure::Configuration => format!("{action}配置不完整，请检查模型和密钥"),
        Failure::InvalidReply => format!("{action}回复无效"),
        Failure::Connection => format!("无法连接{action}服务"),
        Failure::Http(code) => format!("{action}服务返回 HTTP {code}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn change(provider: &str, key: &str) -> Change {
        Change {
            selected: PROVIDERS
                .iter()
                .position(|(id, _)| *id == provider)
                .unwrap(),
            enabled: true,
            translation: false,
            translation_prompt: "仅翻译".into(),
            context: false,
            prompt: "测试".into(),
            url: "http://127.0.0.1:8080/v1".into(),
            mode: LLMApiMode::Responses,
            model: "test-model".into(),
            key: key.into(),
            forget_key: false,
        }
    }
    #[test]
    fn translation_has_its_own_switch_and_prompt_but_shares_the_model() {
        let mut settings = AppSettings::default();
        let mut edit = change("openai", "test");
        edit.enabled = false;
        edit.translation = true;
        edit.apply(&mut settings).unwrap();
        let p = Preferences::from(&settings);
        assert!(p.translation && !p.enabled);
        assert_eq!(p.prompt, "测试");
        assert_eq!(p.translation_prompt, "仅翻译");
        assert!(p.profiles[p.selected].has_key);
        let mut invalid = change("openai", "");
        invalid.translation = true;
        invalid.translation_prompt.clear();
        assert!(invalid.apply(&mut settings).is_err());
    }
    #[test]
    fn providers_and_custom_addresses_do_not_inherit_keys() {
        let mut s = AppSettings::default();
        for (id, _) in PROVIDERS {
            assert!(change(id, "").apply(&mut s.clone()).is_err());
            change(id, id).apply(&mut s).unwrap();
            let saved = build_llm_config_from_settings(&s);
            assert_eq!(saved.api_key, id);
            assert_eq!(saved.model_name, "test-model");
        }
        change("custom", "").apply(&mut s).unwrap();
        let saved = build_llm_config_from_settings(&s);
        assert_eq!(saved.api_key, "custom");
        assert_eq!(saved.api_mode, LLMApiMode::Responses);
        let mut moved = change("custom", "");
        moved.url = "https://example.invalid/v1".into();
        assert!(moved.clone().apply(&mut s.clone()).is_err());
        moved.enabled = false;
        moved.apply(&mut s).unwrap();
        assert!(build_llm_config_from_settings(&s).api_key.is_empty());
        assert_eq!(s.llm_deepseek_api_key, "deepseek");
    }
}
