//! Settings snapshots never carry saved credentials. An explicit reveal request
//! reads one key, and only user edits contribute a credential to a draft.
pub mod catalog;
use crate::{dictation::Job, i18n::tr};
use tokio::sync::oneshot;
use voicex_core::{
    gesture::ProcessingIntent,
    llm::{
        self, Failure, LLMConfig, LLMProviderType, ReasoningChoice, active_custom_endpoint,
        build_llm_config_from_settings,
    },
    settings::{AppSettings, CustomLlmEndpoint},
};

// The built-in DeepSeek credential follows its configured LLM origin.
// ASR and TTS always connect to the official service.
pub(crate) fn validate_deepseek_speech(s: &AppSettings) -> Result<(), &'static str> {
    let official = reqwest::Url::parse(voicex_core::settings::llm::default_deepseek_base_url())
        .expect("DeepSeek endpoint");
    if reqwest::Url::parse(s.llm_deepseek_base_url.trim()).is_ok_and(|url| {
        url.origin() == official.origin() && url.username().is_empty() && url.password().is_none()
    }) {
        Ok(())
    } else {
        Err(deepseek_speech_hint())
    }
}

pub(crate) fn deepseek_speech_hint() -> &'static str {
    tr("DeepSeek 识别和朗读需要官方密钥，当前 LLM 配置无法用于语音服务。")
}

const BUILTINS: [(&str, &str); 6] = [
    ("volcengine", "火山引擎 (Doubao)"),
    ("openai", "OpenAI"),
    ("qwen", "千问 (Qwen)"),
    ("deepseek", "DeepSeek"),
    ("gemini", "Google Gemini"),
    ("anthropic", "Anthropic (Claude)"),
];

#[derive(Clone)]
pub struct Endpoint {
    pub provider: &'static str,
    pub id: Option<String>,
    // Stable across successive edits while a new profile's first write is in flight.
    pub creation_id: Option<String>,
    pub name: String,
    pub config: LLMConfig,
    pub forget_key: bool,
}
pub struct Profile {
    pub endpoint: Endpoint,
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
impl Profile {
    pub fn configured(&self) -> bool {
        self.has_key
            && !self.endpoint.config.model_name.trim().is_empty()
            && !self.endpoint.config.base_url.trim().is_empty()
    }
}
impl Preferences {
    pub fn configured(&self) -> bool {
        (self.enabled || self.translation) && self.profiles[self.selected].configured()
    }
}
impl From<&AppSettings> for Preferences {
    fn from(settings: &AppSettings) -> Self {
        let mut copy = settings.clone();
        let active_id = active_custom_endpoint(settings).map(|e| &e.id);
        let mut selected = 0;
        let mut profiles = Vec::new();
        let mut add = |provider: &'static str, name: &str, id: Option<&String>| {
            if provider == settings.llm_provider_type && (provider != "custom" || id == active_id) {
                selected = profiles.len();
            }
            copy.llm_provider_type = provider.into();
            if let Some(id) = id {
                copy.llm_active_custom_endpoint_id = id.clone();
            }
            if provider == "custom" && id.is_none() {
                copy.llm_custom_endpoints.clear();
            }
            let mut config = build_llm_config_from_settings(&copy);
            let has_key = config.is_valid();
            config.api_key = String::new();
            profiles.push(Profile {
                endpoint: Endpoint {
                    provider,
                    id: id.cloned(),
                    creation_id: None,
                    name: name.into(),
                    config,
                    forget_key: false,
                },
                has_key,
            });
        };
        for (id, title) in BUILTINS {
            add(id, title, None);
        }
        for endpoint in &settings.llm_custom_endpoints {
            add("custom", &endpoint.name, Some(&endpoint.id));
        }
        add("custom", "＋ 添加自定义节点…", None);
        Self {
            profiles,
            selected,
            enabled: settings.enable_llm_correction,
            translation: settings.translation_enabled,
            translation_prompt: settings.translation_prompt_template.clone(),
            context: settings.enable_llm_history_context,
            prompt: settings.llm_prompt_template.clone(),
        }
    }
}

/// Match the original selector. Removing the first row selects its successor.
pub fn delete_custom(s: &mut AppSettings, id: &str) -> Result<(), String> {
    let index = s
        .llm_custom_endpoints
        .iter()
        .position(|e| e.id == id)
        .ok_or(tr("此自定义节点已不存在"))?;
    s.llm_custom_endpoints.remove(index);
    if let Some(next) = s.llm_custom_endpoints.get(index.saturating_sub(1)) {
        s.llm_active_custom_endpoint_id.clone_from(&next.id);
        s.llm_provider_type = "custom".into();
    } else {
        s.llm_active_custom_endpoint_id.clear();
        s.llm_provider_type = "volcengine".into();
    }
    Ok(())
}

pub fn saved_key(s: &AppSettings, provider: &str, id: Option<&str>) -> Option<String> {
    if provider == "custom" {
        // The normal runtime resolver falls back to the first node for an
        // unknown ID. Viewing a credential must always require an exact ID.
        let id = id?;
        return s
            .llm_custom_endpoints
            .iter()
            .find(|e| e.id == id)
            .map(|e| e.api_key.clone());
    }
    BUILTINS
        .iter()
        .any(|(key, _)| *key == provider)
        .then(|| llm::build_llm_config_for_key(s, provider).api_key)
}

#[derive(Clone)]
pub struct Change {
    pub endpoint: Endpoint,
    pub enabled: bool,
    pub translation: bool,
    pub translation_prompt: String,
    pub context: bool,
    pub prompt: String,
}

fn address(value: &str) -> &str {
    value.trim().trim_end_matches('/')
}

impl Endpoint {
    pub fn label(&self) -> &str {
        if self.id.is_some() {
            &self.name
        } else {
            tr(&self.name)
        }
    }

    // The add action is only available on the LLM page.
    pub fn selection_key(&self) -> Option<String> {
        if self.provider == "custom" {
            self.id.as_ref().map(|id| format!("custom:{id}"))
        } else {
            Some(self.provider.into())
        }
    }

    fn stored_config(&self, s: &AppSettings) -> Result<LLMConfig, String> {
        if self.provider == "custom" {
            let Some(id) = self.id.as_ref().or(self.creation_id.as_ref()) else {
                return Ok(self.config.clone());
            };
            if !s.llm_custom_endpoints.iter().any(|e| &e.id == id) {
                if self.id.is_none() {
                    return Ok(self.config.clone());
                }
                return Err(tr("此服务已被删除，请重新打开设置").into());
            }
            Ok(llm::build_llm_config_for_key(s, &format!("custom:{id}")))
        } else {
            Ok(llm::build_llm_config_for_key(s, self.provider))
        }
    }

    /// Save, refresh and probe share the exact same destination and credential rules.
    fn resolve(&self, s: &AppSettings) -> Result<LLMConfig, String> {
        let mut c = self.config.clone();
        c.base_url = address(&c.base_url).into();
        llm::validate_endpoint(&c.base_url).map_err(tr)?;
        c.model_name = c.model_name.trim().into();
        c.api_key = c.api_key.trim().into();
        if self.forget_key {
            c.api_key.clear();
        } else if c.api_key.is_empty() {
            let saved = self.stored_config(s)?;
            if address(&saved.base_url) == c.base_url {
                c.api_key = saved.api_key;
            }
        }
        Ok(c)
    }

    fn apply(self, s: &mut AppSettings, required: bool) -> Result<(), String> {
        let c = self.resolve(s)?;
        // An address blur must not silently delete a saved credential, even
        // while correction and translation are disabled.
        if !self.forget_key && c.api_key.is_empty() && !self.stored_config(s)?.api_key.is_empty() {
            return Err(tr("服务地址已更改，请重新填写密钥或明确清除原密钥。").into());
        }
        if required && (c.model_name.is_empty() || !c.is_valid()) {
            return Err(tr("请填写模型 ID 和 API Key。修改服务地址后需要重新填写密钥。").into());
        }
        let effort = match c.reasoning {
            ReasoningChoice::Lowest => None,
            ReasoningChoice::ServerDefault => Some("server_default".into()),
            ReasoningChoice::Effort(value) => Some(value),
        };
        use LLMProviderType::*;
        let builtin = match c.provider_type {
            Volcengine => Some((
                &mut s.llm_volcengine_base_url,
                &mut s.llm_volcengine_api_key,
                &mut s.llm_volcengine_model,
                &mut s.llm_volcengine_reasoning_effort,
            )),
            Openai => {
                if let Some(tier) = c.openai_service_tier {
                    s.llm_openai_service_tier = tier;
                }
                Some((
                    &mut s.llm_openai_base_url,
                    &mut s.llm_openai_api_key,
                    &mut s.llm_openai_model,
                    &mut s.llm_openai_reasoning_effort,
                ))
            }
            Qwen => Some((
                &mut s.llm_qwen_base_url,
                &mut s.llm_qwen_api_key,
                &mut s.llm_qwen_model,
                &mut s.llm_qwen_reasoning_effort,
            )),
            Deepseek => Some((
                &mut s.llm_deepseek_base_url,
                &mut s.llm_deepseek_api_key,
                &mut s.llm_deepseek_model,
                &mut s.llm_deepseek_reasoning_effort,
            )),
            Gemini => Some((
                &mut s.llm_gemini_base_url,
                &mut s.llm_gemini_api_key,
                &mut s.llm_gemini_model,
                &mut s.llm_gemini_reasoning_effort,
            )),
            Anthropic => Some((
                &mut s.llm_anthropic_base_url,
                &mut s.llm_anthropic_api_key,
                &mut s.llm_anthropic_model,
                &mut s.llm_anthropic_reasoning_effort,
            )),
            Custom => None,
        };
        if let Some((url, key, model, reasoning)) = builtin {
            if c.provider_type != Gemini {
                *url = c.base_url;
            }
            *key = c.api_key;
            *model = c.model_name;
            *reasoning = effort;
        } else {
            let name = self.name.trim();
            if name.is_empty() {
                return Err(tr("请填写自定义服务名称").into());
            }
            llm::validate_extra_body(c.extra_body.as_deref()).map_err(tr)?;
            let existing = self.id.is_some();
            let id = self
                .id
                .or(self.creation_id)
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let endpoint = CustomLlmEndpoint {
                id: id.clone(),
                name: name.into(),
                base_url: c.base_url,
                api_key: c.api_key,
                model: c.model_name,
                api_mode: c.api_mode.as_str().into(),
                reasoning_effort: effort.unwrap_or_default(),
                extra_body: c.extra_body.unwrap_or_default(),
            };
            if let Some(target) = s.llm_custom_endpoints.iter_mut().find(|e| e.id == id) {
                *target = endpoint;
            } else if existing {
                return Err(tr("此节点已被删除，请重新选择服务").into());
            } else {
                s.llm_custom_endpoints.push(endpoint);
            }
            s.llm_active_custom_endpoint_id = id;
        }
        s.llm_provider_type = self.provider.into();
        Ok(())
    }
}

impl Change {
    pub fn apply(self, s: &mut AppSettings) -> Result<(), String> {
        if self.enabled && self.prompt.trim().is_empty() {
            return Err(tr("请填写润色提示词，或恢复默认提示词。").into());
        }
        if self.translation && self.translation_prompt.trim().is_empty() {
            return Err(tr("请填写翻译提示词，或恢复默认提示词。").into());
        }
        let switching = self.endpoint.provider != s.llm_provider_type
            || (self.endpoint.provider == "custom"
                && self.endpoint.id.as_deref() != Some(&s.llm_active_custom_endpoint_id));
        self.endpoint
            .apply(s, self.enabled || self.translation || switching)?;
        s.translation_enabled = self.translation;
        s.translation_prompt_template = self.translation_prompt;
        s.enable_llm_correction = self.enabled;
        s.enable_llm_history_context = self.context;
        s.llm_prompt_template = self.prompt;
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Restore,
    Models,
    Probe,
}

pub enum Answer {
    Cached(catalog::Snapshot),
    Models(Vec<String>),
    Probe(Box<llm::LlmProviderProbeResult>),
}

pub struct Request {
    pub operation: Operation,
    pub endpoint: Endpoint,
    pub reply: oneshot::Sender<Result<Answer, String>>,
}

impl Request {
    pub fn start(
        self,
        settings: Option<&AppSettings>,
        cache: Option<(
            &voicex_core::storage::Database,
            crossbeam_channel::Sender<Job>,
        )>,
    ) {
        let Self {
            operation,
            endpoint,
            mut reply,
        } = self;
        if reply.is_closed() {
            return;
        }
        let config = settings
            .ok_or_else(|| tr("无法读取模型配置").to_string())
            .and_then(|s| endpoint.resolve(s));
        let config = match config {
            Ok(c) => c,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        if operation == Operation::Restore {
            let result = cache
                .ok_or_else(|| anyhow::anyhow!("No database"))
                .and_then(|(db, _)| catalog::restore(db, endpoint.provider, &config))
                .map(Answer::Cached)
                .map_err(|e| {
                    log::warn!("Unable to read model cache: {e}");
                    tr("无法读取模型缓存，请手动刷新。").into()
                });
            let _ = reply.send(result);
            return;
        }
        let save = cache
            .filter(|_| {
                operation == Operation::Models
                    && (config.is_valid() || endpoint.provider == "custom")
            })
            .map(|(_, jobs)| (jobs, catalog::key(endpoint.provider, &config)));
        crate::runtime::spawn(async move {
            tokio::select! {
                biased;
                _=reply.closed()=>{},
                result=run(operation,config) => {
                    if let Some((jobs,key))=save {
                        let models=match &result {Ok(Answer::Models(list))=>Some(list.clone()),_=>None};
                        let _=jobs.send(Job::CacheModels(catalog::Update{key,models}));
                    }
                    let _=reply.send(result);
                }
            }
        });
    }
}

fn describe_probe_error(issue: llm::ProbeError) -> String {
    let failure = match issue {
        llm::ProbeError::Timeout => Failure::Timeout,
        llm::ProbeError::Empty => {
            return tr("模型返回了空内容，请检查模型和推理设置").into();
        }
        llm::ProbeError::Provider(llm::LLMError::HttpStatus {
            status: 400,
            ref body,
            ..
        }) if body
            .to_ascii_lowercase()
            .contains("credit balance is too low") =>
        {
            return tr("账户余额不足，请检查服务商的账单与额度。").into();
        }
        llm::ProbeError::Provider(err) => Failure::from(err),
    };
    match failure {
        Failure::Timeout => tr("模型响应超时，请重试").into(),
        Failure::Connection => tr("无法连接模型服务，请检查服务地址和网络").into(),
        Failure::Http(code @ (401 | 403)) => {
            tr_format!(
                "HTTP {code}，请检查密钥和模型访问权限",
                "HTTP {code} · Check your API key and model access"
            )
        }
        Failure::Http(429) => tr("HTTP 429，请求过于频繁或额度不足").into(),
        Failure::Http(code) => {
            tr_format!(
                "模型服务返回 HTTP {code}，请检查服务地址、模型 ID 和请求参数",
                "HTTP {code} · Check endpoint, model ID and parameters"
            )
        }
        Failure::Configuration => tr("请求配置无效，请检查模型和额外参数").into(),
        Failure::InvalidReply => tr("无法解析模型回复，请检查接口协议").into(),
    }
}

async fn run(operation: Operation, config: LLMConfig) -> Result<Answer, String> {
    match operation {
        Operation::Restore => unreachable!("Cache reads stay on the database worker"),
        Operation::Models => {
            if !config.is_valid() && config.provider_type != LLMProviderType::Custom {
                return Err(tr("请填写当前服务的 API Key").into());
            }
            let list = llm::list_llm_models(
                config.provider_type,
                config.api_mode,
                config.base_url,
                config.api_key,
            )
            .await
            .map_err(|reason| {
                tr_format!(
                    "模型列表加载失败，可手动输入模型 ID · {reason}",
                    "Could not load models. Enter an ID manually. {reason}"
                )
            })?;
            Ok(Answer::Models(list))
        }
        Operation::Probe => {
            if !config.missing_request_fields().is_empty() {
                return Err(tr("请填写服务地址、API Key 和模型 ID").into());
            }
            llm::validate_extra_body(config.extra_body.as_deref()).map_err(tr)?;
            let result = llm::probe_provider_with_error(config, describe_probe_error).await?;
            if !result.ok {
                let reason = result
                    .error_message
                    .as_deref()
                    .unwrap_or(tr("模型测试失败"));
                return Err(match result.response_time_ms {
                    Some(ms) => format!("{reason} · {ms} ms"),
                    None => reason.to_owned(),
                });
            }
            Ok(Answer::Probe(Box::new(result)))
        }
    }
}

pub fn notice(reason: Failure, intent: ProcessingIntent) -> String {
    let action = match intent {
        ProcessingIntent::Assistant => tr("润色"),
        ProcessingIntent::TranslateEn => tr("翻译"),
    };
    match reason {
        Failure::Timeout => tr_format!("{action}超时", "{action} timed out"),
        Failure::Configuration => tr_format!(
            "{action}配置不完整，请检查模型和密钥",
            "Check the model and key for {action}"
        ),
        Failure::InvalidReply => tr_format!("{action}回复无效", "Invalid response from {action}"),
        Failure::Connection => tr_format!(
            "无法连接{action}服务",
            "Could not connect to the {action} service"
        ),
        Failure::Http(code) => tr_format!(
            "{action}服务返回 HTTP {code}",
            "{action} returned HTTP {code}"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use voicex_core::llm::LLMApiMode;
    #[test]
    fn low_balance_is_distinct_from_other_bad_requests_and_hides_server_text() {
        let describe = |body: &str| {
            describe_probe_error(llm::ProbeError::Provider(llm::LLMError::HttpStatus {
                status: 400,
                body: body.into(),
                retry_after: None,
            }))
        };
        let message = describe("Your credit balance is too low. private details");
        assert!(message.contains("余额不足"));
        assert!(!message.contains("private"));
        assert!(describe("invalid model").contains("HTTP 400"));
    }

    fn change(provider: &str, key: &str) -> Change {
        let mut endpoint = Preferences::from(&AppSettings::default())
            .profiles
            .into_iter()
            .find(|p| p.endpoint.provider == provider)
            .unwrap()
            .endpoint;
        endpoint.config.api_key = key.into();
        endpoint.config.model_name = "test-model".into();
        if provider == "custom" {
            endpoint.name = "Custom".into();
            endpoint.config.base_url = "http://127.0.0.1:8080/v1".into();
            endpoint.config.api_mode = LLMApiMode::Responses;
        }
        Change {
            endpoint,
            enabled: true,
            translation: false,
            translation_prompt: "仅翻译".into(),
            context: false,
            prompt: "测试".into(),
        }
    }
    #[test]
    fn successive_prompts_keep_local_lineage_and_surface_a_concurrent_edit() {
        use crate::inputs::{Edit, FormBase, FormWrites};
        use voicex_core::{
            storage::Database,
            sync_v2::{knowledge, store},
        };
        use voicex_sync_protocol::SyncDomain;
        let root = tempfile::tempdir().unwrap();
        let db = Database::open(root.path()).unwrap();
        let conn = db.connection();
        let device = db.get_or_create_device_id().unwrap();
        store::upsert_sync_space_tx(
            conn,
            "lab",
            "selfhost",
            "https://sync.invalid",
            "test",
            "test",
            &device,
            true,
            true,
            Some("fixture"),
            true,
        )
        .unwrap();
        knowledge::set_enabled(conn, "lab", SyncDomain::Prompts, true).unwrap();
        let cfg = db.get_settings().unwrap();
        let writes = FormWrites::new(FormBase::Polish(
            cfg.llm_prompt_template,
            cfg.translation_prompt_template,
        ));
        let save = |prompt: &str| {
            let mut form = change("openai", "fixture");
            form.prompt = prompt.to_owned();
            Edit::Polish(Box::new(form)).persist(&db, Some(writes.clone()))
        };
        save("draft one").unwrap();
        assert!(save("").is_err());
        save("draft two").unwrap();
        assert_eq!(db.get_settings().unwrap().llm_prompt_template, "draft two");
        assert!(knowledge::status(conn).unwrap().conflicts.is_empty());

        // A second writer saw draft two. The local editor still has not seen its change.
        let mut other = db.get_settings().unwrap();
        other.llm_prompt_template = "other writer".into();
        db.save_settings(&other).unwrap();
        save("draft three").unwrap();
        assert_eq!(knowledge::status(conn).unwrap().conflicts.len(), 1);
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
    fn deleting_custom_nodes_selects_the_neighbour_then_volcengine() {
        let mut s = AppSettings::default();
        s.llm_volcengine_api_key = "builtin".into();
        for id in ["one", "two", "three"] {
            let mut draft = change("custom", id);
            draft.endpoint.creation_id = Some(id.into());
            draft.apply(&mut s).unwrap();
        }
        // Equal display names must not affect selection or credential lookup.
        s.llm_active_custom_endpoint_id = "two".into();
        assert!(delete_custom(&mut s, "missing").is_err());
        assert_eq!(s.llm_active_custom_endpoint_id, "two");
        delete_custom(&mut s, "two").unwrap();
        assert_eq!(s.llm_active_custom_endpoint_id, "one");
        assert!(saved_key(&s, "custom", Some("two")).is_none());
        assert!(saved_key(&s, "custom", None).is_none());
        let mut stale = change("custom", "replacement");
        stale.endpoint.id = Some("two".into());
        assert!(stale.apply(&mut s).is_err());
        delete_custom(&mut s, "one").unwrap();
        assert_eq!(s.llm_active_custom_endpoint_id, "three");
        assert_eq!(build_llm_config_from_settings(&s).api_key, "three");
        delete_custom(&mut s, "three").unwrap();
        assert!(s.llm_custom_endpoints.is_empty() && s.llm_active_custom_endpoint_id.is_empty());
        assert_eq!(s.llm_provider_type, "volcengine");
        assert_eq!(build_llm_config_from_settings(&s).api_key, "builtin");
        assert!(s.enable_llm_correction);
    }
    #[test]
    fn multiple_writes_of_one_new_profile_update_the_same_record() {
        let mut s = AppSettings::default();
        let mut draft = change("custom", "fixture");
        draft.endpoint.creation_id = Some("draft".into());
        draft.clone().apply(&mut s).unwrap();
        draft.endpoint.name = "Renamed".into();
        draft.endpoint.config.api_key.clear();
        draft.apply(&mut s).unwrap();
        assert_eq!(s.llm_custom_endpoints.len(), 1);
        assert_eq!(s.llm_custom_endpoints[0].name, "Renamed");
        assert_eq!(s.llm_custom_endpoints[0].api_key, "fixture");
    }
    #[test]
    fn named_services_keep_separate_keys_models_and_request_fields() {
        let mut s = AppSettings::default();
        let mut first = change("custom", "first-key");
        first.endpoint.name = "First".into();
        first.endpoint.config.extra_body = Some(r#"{"temperature":0.3}"#.into());
        first.endpoint.config.reasoning = ReasoningChoice::Effort("medium".into());
        first.apply(&mut s).unwrap();
        let mut second = change("custom", "second-key");
        second.endpoint.name = "Second".into();
        second.endpoint.config.model_name = "new-model".into();
        second.apply(&mut s).unwrap();
        let prefs = Preferences::from(&s);
        assert_eq!(prefs.profiles[prefs.selected].endpoint.name, "Second");
        assert!(
            prefs
                .profiles
                .iter()
                .all(|p| p.endpoint.config.api_key.is_empty())
        );
        let mut draft = prefs
            .profiles
            .into_iter()
            .find(|p| p.endpoint.name == "First")
            .unwrap()
            .endpoint;
        draft.config.api_mode = LLMApiMode::ChatCompletions;
        draft.config.model_name = "unknown-model-id".repeat(8);
        let saved = draft.resolve(&s).unwrap();
        assert_eq!(saved.api_key, "first-key");
        assert_eq!(saved.extra_body.as_deref(), Some(r#"{"temperature":0.3}"#));
        draft.apply(&mut s, true).unwrap();
        assert_eq!(s.llm_custom_endpoints.len(), 2);
        let active = build_llm_config_from_settings(&s);
        assert_eq!(active.api_mode, LLMApiMode::ChatCompletions);
        assert_eq!(active.model_name, saved.model_name);
        assert_eq!(active.reasoning, saved.reasoning);
        assert_eq!(s.llm_custom_endpoints[1].api_key, "second-key");
    }
    #[test]
    fn a_changed_address_never_sends_the_stored_key_or_saves_a_failed_draft() {
        let mut s = AppSettings::default();
        change("openai", "saved-key").apply(&mut s).unwrap();
        let mut draft = change("openai", "");
        draft.endpoint.config.base_url = "https://example.invalid/v1".into();
        assert!(draft.endpoint.resolve(&s).unwrap().api_key.is_empty());
        assert!(draft.apply(&mut s).is_err());
        assert_eq!(s.llm_openai_api_key, "saved-key");
        let mut invalid = change("custom", "test");
        invalid.endpoint.config.extra_body = Some("[]".into());
        assert!(invalid.apply(&mut s).is_err());
        assert!(s.llm_custom_endpoints.is_empty());
        assert_eq!(s.llm_provider_type, "openai");
    }
    #[test]
    fn providers_and_custom_addresses_do_not_inherit_keys() {
        let mut s = AppSettings::default();
        for (id, _) in BUILTINS.into_iter().chain([("custom", "Custom")]) {
            assert!(change(id, "").apply(&mut s.clone()).is_err());
            change(id, id).apply(&mut s).unwrap();
            let saved = build_llm_config_from_settings(&s);
            assert_eq!(saved.api_key, id);
            assert_eq!(saved.model_name, "test-model");
        }
        let mut saved_change = change("custom", "");
        saved_change.endpoint.id = Some(s.llm_active_custom_endpoint_id.clone());
        saved_change.clone().apply(&mut s).unwrap();
        let saved = build_llm_config_from_settings(&s);
        assert_eq!(saved.api_key, "custom");
        assert_eq!(saved.api_mode, LLMApiMode::Responses);
        let mut moved = saved_change;
        moved.endpoint.config.base_url = "https://example.invalid/v1".into();
        assert!(moved.clone().apply(&mut s.clone()).is_err());
        moved.enabled = false;
        assert!(moved.clone().apply(&mut s).is_err());
        assert_eq!(build_llm_config_from_settings(&s).api_key, "custom");
        moved.endpoint.forget_key = true;
        moved.apply(&mut s).unwrap();
        assert!(build_llm_config_from_settings(&s).api_key.is_empty());
        assert_eq!(s.llm_deepseek_api_key, "deepseek");
    }
}
