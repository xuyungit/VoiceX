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
    if s.services.bound("asr:deepseek").is_some() || s.services.bound("tts:deepseek").is_some() {
        return Ok(());
    }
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
    pub account: Option<String>,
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
    pub polish_ready: bool,
    pub translation_ready: bool,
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
        (self.enabled && self.polish_ready) || (self.translation && self.translation_ready)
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
                    account: None,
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
        // Keep one placeholder for the active (possibly incomplete) service.
        // Other entries come from compatible local connections.
        if settings.services.revision > 0 {
            if settings.llm_provider_type == "custom" && active_id.is_none() {
                selected = profiles.len() - 1;
                let missing = &mut profiles[selected].endpoint;
                missing.name = tr("所选服务不可用").into();
                missing.id = Some(settings.llm_active_custom_endpoint_id.clone());
            }
            let base = profiles;
            profiles = Vec::new();
            let active = selected;
            for (i, profile) in base.into_iter().enumerate() {
                let Some(key) = profile.endpoint.selection_key() else {
                    continue;
                };
                let slot = voicex_core::settings::services::llm_slot(&key);
                if settings.services.bound(&slot).is_none() && i == active {
                    selected = profiles.len();
                    let mut endpoint = profile.endpoint.clone();
                    endpoint.name = format!("{} · {}", endpoint.name, tr("未连接"));
                    profiles.push(Profile {
                        endpoint,
                        has_key: profile.has_key,
                    });
                }
                for a in settings
                    .services
                    .accounts
                    .iter()
                    .filter(|a| a.supports(&slot))
                {
                    let current = settings.services.bindings.get(&slot) == Some(&a.id);
                    if current && i == active {
                        selected = profiles.len();
                    }
                    let mut endpoint = profile.endpoint.clone();
                    if !current {
                        let mut projected = settings.clone();
                        if projected.bind(&slot, &a.id).is_err() {
                            continue;
                        }
                        endpoint.config = llm::build_llm_config_for_key(&projected, &key);
                        endpoint.config.api_key.clear();
                    }
                    endpoint.account = Some(a.id.clone());
                    endpoint.name = crate::shell::services::label(a, &settings.services);
                    profiles.push(Profile {
                        endpoint,
                        has_key: a.complete(),
                    });
                }
            }
        }
        let ready = |task| {
            settings.task_settings(task).is_ok_and(|s| {
                llm::validate_llm_provider_key(&s, "follow").is_ok()
                    && build_llm_config_from_settings(&s)
                        .missing_request_fields()
                        .is_empty()
            })
        };
        Self {
            polish_ready: ready(voicex_core::settings::services::Task::Polish),
            translation_ready: ready(voicex_core::settings::services::Task::Translate),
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

#[derive(Clone)]
pub struct Change {
    pub enabled: bool,
    pub translation: bool,
    pub translation_prompt: String,
    pub context: bool,
    pub prompt: String,
}

fn address(value: &str) -> &str {
    value.trim().trim_end_matches('/')
}

// Keep the task-specific options (reasoning, tier and extra body) attached
// to their original model and connection, just like the task editor.
pub fn history_models(
    s: &AppSettings,
    task: voicex_core::settings::services::Task,
    cached: &std::collections::BTreeMap<String, Vec<String>>,
) -> Result<crate::history_task::Choices<voicex_core::settings::services::Model>, String> {
    use crate::history_task::{Choices, Provider};
    use voicex_core::settings::services::llm_slot;
    let mut groups = Vec::new();
    let default = s.default_model();
    let active = s.services.tasks.get(&task).unwrap_or(&default);
    for a in s.services.accounts.iter().filter(|a| a.complete()) {
        let key = if a.slot.starts_with("custom:") {
            &a.slot
        } else if let Some((key, _)) = BUILTINS.iter().find(|(key, _)| a.supports(&llm_slot(key))) {
            *key
        } else {
            continue;
        };
        let mut view = s.clone();
        view.bind(&llm_slot(key), &a.id)?;
        let preset = view.model_for(key);
        let mut models = Vec::new();
        let remembered = s
            .services
            .memory
            .iter()
            .rev()
            .filter(|(t, _)| *t == Some(task) || t.is_none())
            .map(|(_, m)| m);
        for m in [active, &preset].into_iter().chain(remembered) {
            if m.account == a.id
                && m.provider == key
                && !m.model.is_empty()
                && !models.iter().any(|(id, _)| id == &m.model)
            {
                models.push((m.model.clone(), m.clone()));
            }
        }
        let config = llm::build_llm_config_for_key(&view, key);
        let provider = if key.starts_with("custom:") {
            "custom"
        } else {
            key
        };
        let scope = catalog::scoped_key(provider, &config, Some(&(a.id.clone(), a.revision)));
        if let Some(ids) = cached.get(&scope) {
            let known = models.len();
            for id in ids {
                if !models[..known].iter().any(|(name, _)| name == id) {
                    models.push((
                        id.clone(),
                        voicex_core::settings::services::Model {
                            account: a.id.clone(),
                            provider: key.into(),
                            model: id.clone(),
                            ..Default::default()
                        },
                    ));
                }
            }
        }
        if !models.is_empty() {
            groups.push((
                crate::shell::services::ProviderOrder::account(a),
                active.account == a.id && active.model == models[0].0,
                Provider {
                    label: crate::shell::services::label(a, &s.services),
                    models,
                    selected: Some(0),
                },
            ));
        }
    }
    Ok(Choices::ordered(groups))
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
        if let Some(id) = &self.account {
            let key = self.selection_key().ok_or("Missing model service")?;
            let mut view = s.clone();
            view.bind(&voicex_core::settings::services::llm_slot(&key), id)?;
            return Ok(llm::build_llm_config_for_key(&view, &key));
        }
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

    pub(crate) fn apply(self, s: &mut AppSettings, required: bool) -> Result<(), String> {
        let c = self.resolve(s)?;
        if let Some(id) = &self.account {
            let slot = voicex_core::settings::services::llm_slot(
                &self.selection_key().ok_or("Missing model service")?,
            );
            s.bind(&slot, id)?;
        }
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
            let name = self
                .account
                .as_deref()
                .and_then(|id| s.services.get(id))
                .map(|a| a.name.trim())
                .unwrap_or_else(|| self.name.trim());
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

impl Endpoint {
    pub fn apply_default(self, s: &mut AppSettings) -> Result<(), String> {
        let switching = self.provider != s.llm_provider_type
            || (self.provider == "custom"
                && self.id.as_deref() != Some(&s.llm_active_custom_endpoint_id));
        let connected = self
            .account
            .as_deref()
            .and_then(|id| s.services.get(id))
            .is_some_and(|a| a.complete());
        if !connected
            && s.services.revision != 0
            && self.config.api_key.is_empty()
            && !self.forget_key
            && !switching
        {
            return Err(tr("未连接").into());
        }
        let old = s.default_model();
        self.apply(
            s,
            s.enable_llm_correction || s.translation_enabled || switching,
        )?;
        if old != s.default_model() {
            s.services.remember(None, old);
        }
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
    Denied(String),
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
        bus: Option<crate::Bus>,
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
        let account = settings
            .and_then(|s| s.services.get(endpoint.account.as_deref()?))
            .map(|a| (a.id.clone(), a.revision));
        if operation == Operation::Restore {
            let result = cache
                .ok_or_else(|| anyhow::anyhow!("No database"))
                .and_then(|(db, _)| {
                    catalog::restore_for(db, endpoint.provider, &config, account.as_ref())
                })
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
            .map(|(_, jobs)| {
                (
                    jobs,
                    catalog::scoped_key(endpoint.provider, &config, account.as_ref()),
                )
            });
        crate::runtime::spawn(async move {
            let report = |status| {
                if let (Some(bus), Some(key), Some(issue)) = (
                    &bus,
                    &account,
                    crate::connection_check::Issue::http(
                        status,
                        voicex_core::settings::services::Capability::Llm,
                    ),
                ) {
                    issue.send(bus, key.clone());
                }
            };

            tokio::select! {
                biased;
                _=reply.closed()=>{},
                result=run(operation,config,report) => {
                    if let Some((jobs,key))=save {
                        let models=match &result {Ok(Answer::Models(list))=>Some(list.clone()),_=>None};
                        let _=jobs.send(Job::CacheModels(catalog::Update{key,models,account}));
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

async fn run(
    operation: Operation,
    config: LLMConfig,
    report: impl Fn(u16),
) -> Result<Answer, String> {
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
                if crate::connection_check::Failure::catalog(&reason)
                    == crate::connection_check::Failure::Authentication
                {
                    report(401);
                }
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
            let mut denied = false;
            let result = llm::probe_provider_with_error(config, |error| {
                // Only a model-specific denial is evidence about this model.
                // A generic 403, quota or expired credential is not.
                if let llm::ProbeError::Provider(llm::LLMError::HttpStatus {
                    status: 403,
                    body,
                    ..
                }) = &error
                {
                    let body = body.to_ascii_lowercase();
                    denied = [
                        "model_not_allowed",
                        "model_access_denied",
                        "not have access to model",
                        "permission to access this model",
                    ]
                    .iter()
                    .any(|s| body.contains(s));
                }
                if let llm::ProbeError::Provider(llm::LLMError::HttpStatus { status, .. }) = &error
                {
                    report(*status);
                }
                describe_probe_error(error)
            })
            .await?;
            if denied {
                return Ok(Answer::Denied(result.error_message.unwrap_or_default()));
            }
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

    fn change(provider: &str, key: &str) -> Endpoint {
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
        endpoint
    }
    fn controls() -> Change {
        Change {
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
            let mut form = controls();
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
        change("openai", "test")
            .apply_default(&mut settings)
            .unwrap();
        let mut edit = controls();
        edit.enabled = false;
        edit.translation = true;
        edit.apply(&mut settings).unwrap();
        let p = Preferences::from(&settings);
        assert!(p.translation && !p.enabled);
        assert_eq!(p.prompt, "测试");
        assert_eq!(p.translation_prompt, "仅翻译");
        assert!(p.profiles[p.selected].has_key);
        let mut invalid = controls();
        invalid.translation = true;
        invalid.translation_prompt.clear();
        assert!(invalid.apply(&mut settings).is_err());
    }
    #[test]
    fn deleting_active_custom_nodes_never_redirects_to_a_neighbour() {
        let mut s = AppSettings::default();
        s.llm_volcengine_api_key = "builtin".into();
        for id in ["one", "two", "three"] {
            let mut draft = change("custom", id);
            draft.creation_id = Some(id.into());
            draft.apply_default(&mut s).unwrap();
        }
        // Equal display names must not affect selection or credential lookup.
        s.llm_active_custom_endpoint_id = "two".into();
        s.import_services();
        assert!(s.remove_account("missing", true).is_err());
        s.remove_account("two", true).unwrap();
        assert_eq!(s.llm_active_custom_endpoint_id, "two");
        assert!(build_llm_config_from_settings(&s).api_key.is_empty());
        assert!(llm::validate_llm_provider_key(&s, "follow").is_err());
        let mut stale = change("custom", "replacement");
        stale.id = Some("two".into());
        assert!(stale.apply_default(&mut s).is_err());
        assert_eq!(s.llm_custom_endpoints.len(), 2);
    }
    #[test]
    fn multiple_writes_of_one_new_profile_update_the_same_record() {
        let mut s = AppSettings::default();
        let mut draft = change("custom", "fixture");
        draft.creation_id = Some("draft".into());
        draft.clone().apply_default(&mut s).unwrap();
        draft.name = "Renamed".into();
        draft.config.api_key.clear();
        draft.apply_default(&mut s).unwrap();
        assert_eq!(s.llm_custom_endpoints.len(), 1);
        assert_eq!(s.llm_custom_endpoints[0].name, "Renamed");
        assert_eq!(s.llm_custom_endpoints[0].api_key, "fixture");
    }
    #[test]
    fn named_services_keep_separate_keys_models_and_request_fields() {
        let mut s = AppSettings::default();
        let mut first = change("custom", "first-key");
        first.name = "First".into();
        first.config.extra_body = Some(r#"{"temperature":0.3}"#.into());
        first.config.reasoning = ReasoningChoice::Effort("medium".into());
        first.apply_default(&mut s).unwrap();
        let mut second = change("custom", "second-key");
        second.name = "Second".into();
        second.config.model_name = "new-model".into();
        second.apply_default(&mut s).unwrap();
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
        change("openai", "saved-key").apply_default(&mut s).unwrap();
        let mut draft = change("openai", "");
        draft.config.base_url = "https://example.invalid/v1".into();
        assert!(draft.resolve(&s).unwrap().api_key.is_empty());
        assert!(draft.apply_default(&mut s).is_err());
        assert_eq!(s.llm_openai_api_key, "saved-key");
        let mut invalid = change("custom", "test");
        invalid.config.extra_body = Some("[]".into());
        assert!(invalid.apply_default(&mut s).is_err());
        assert!(s.llm_custom_endpoints.is_empty());
        assert_eq!(s.llm_provider_type, "openai");
    }
    #[test]
    fn providers_and_custom_addresses_do_not_inherit_keys() {
        let mut s = AppSettings {
            enable_llm_correction: true,
            ..Default::default()
        };
        for (id, _) in BUILTINS.into_iter().chain([("custom", "Custom")]) {
            assert!(change(id, "").apply_default(&mut s.clone()).is_err());
            change(id, id).apply_default(&mut s).unwrap();
            let saved = build_llm_config_from_settings(&s);
            assert_eq!(saved.api_key, id);
            assert_eq!(saved.model_name, "test-model");
        }
        let mut saved_change = change("custom", "");
        saved_change.id = Some(s.llm_active_custom_endpoint_id.clone());
        saved_change.clone().apply_default(&mut s).unwrap();
        let saved = build_llm_config_from_settings(&s);
        assert_eq!(saved.api_key, "custom");
        assert_eq!(saved.api_mode, LLMApiMode::Responses);
        let mut moved = saved_change;
        moved.config.base_url = "https://example.invalid/v1".into();
        assert!(moved.clone().apply_default(&mut s.clone()).is_err());
        s.enable_llm_correction = false;
        s.translation_enabled = false;
        assert!(moved.clone().apply_default(&mut s).is_err());
        assert_eq!(build_llm_config_from_settings(&s).api_key, "custom");
        moved.forget_key = true;
        moved.apply_default(&mut s).unwrap();
        assert!(build_llm_config_from_settings(&s).api_key.is_empty());
        assert_eq!(s.llm_deepseek_api_key, "deepseek");
    }
}
