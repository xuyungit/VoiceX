//! Local connections. Existing adapters consume a projection of the selected
//! accounts. Only the registry stores credentials on disk.
use super::{AppSettings, CustomLlmEndpoint, OpenAiServiceTier, llm};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

mod capabilities;
mod volcengine;
pub use capabilities::*;
pub use volcengine::*;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, Eq, PartialEq, Ord, PartialOrd)]
pub enum Task {
    Polish,
    Translate,
    ReadTranslate,
    Summary,
    Preprocess,
}
impl Task {
    pub const READING: [Self; 3] = [Self::ReadTranslate, Self::Summary, Self::Preprocess];
    pub const ALL: [Self; 5] = [
        Self::Polish,
        Self::Translate,
        Self::ReadTranslate,
        Self::Summary,
        Self::Preprocess,
    ];
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Model {
    pub account: String,
    pub provider: String,
    pub model: String,
    pub effort: Option<String>,
    pub tier: OpenAiServiceTier,
    pub extra: String,
}
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Access {
    pub key: String,
    pub secondary: String,
    pub target: String,
    pub resource: String,
    pub project: String,
}
impl std::fmt::Debug for Access {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Access(..)")
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub slot: String,
    pub access: Access,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volc_peer: Option<VolcRoute>,
    pub revision: u64,
    #[serde(skip)]
    pub has_key: bool,
    #[serde(skip)]
    pub has_secondary: bool,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Services {
    pub accounts: Vec<Account>,
    pub bindings: BTreeMap<String, String>,
    pub tasks: BTreeMap<Task, Model>,
    pub memory: Vec<(Option<Task>, Model)>,
    pub preferences: BTreeMap<String, BTreeMap<String, serde_json::Value>>,
    pub packed: bool,
    pub revision: u64,
}

// Each entry describes one credential type and the non-secret address fields
// which must travel with it. The shared speech routes have no flat field.
macro_rules! routes {
    ($($slot:literal => $key:ident $(,$attr:ident:$field:ident)*;)*)=>{
        pub const ROUTES:&[&str]=&[$($slot,)*];
        impl AppSettings {
            pub fn access(&self,slot:&str)->Access {
                match slot {
                    $($slot => Access{key:self.$key.clone(),$($attr:self.$field.clone(),)*..Default::default()},)*
                    _=> self.llm_custom_endpoints.iter().find(|e|Some(e.id.as_str())==slot.strip_prefix("custom:")).map(|e| Access{key:e.api_key.clone(),target:e.base_url.clone(),resource:e.api_mode.clone(),..Default::default()}).unwrap_or_default()
                }
            }
            fn project(&mut self,slot:&str,a:Access) {
                match slot {
                    $($slot => { self.$key=a.key;$(self.$field=a.$attr;)* },)*
                    _=> if let Some(e)=self.llm_custom_endpoints.iter_mut().find(|e|Some(e.id.as_str())==slot.strip_prefix("custom:")){
                        e.api_key=a.key; e.base_url=a.target; e.api_mode=a.resource;
                    }
                }
            }
        }
    }
}
routes! {
    "asr:volcengine"=>asr_access_key,secondary:asr_app_key,resource:asr_resource_id,target:asr_ws_url;
    "asr:google"=>google_stt_api_key,project:google_stt_project_id,resource:google_stt_location;
    "asr:tencent"=>tencent_asr_secret_key,secondary:tencent_asr_secret_id,project:tencent_asr_app_id;
    "asr:funasr"=>funasr_api_key,target:funasr_ws_url;
    "asr:qwen"=>qwen_asr_api_key,target:qwen_asr_ws_url,project:qwen_asr_workspace_id;
    "asr:openai"=>openai_asr_api_key,target:openai_asr_base_url;
    "asr:gemini"=>gemini_api_key;
    "asr:mimo"=>mimo_api_key,target:mimo_base_url;
    "asr:stepaudio"=>stepaudio_api_key,target:stepaudio_base_url;
    "asr:cohere"=>cohere_api_key;
    "asr:elevenlabs"=>elevenlabs_api_key;
    "asr:assemblyai"=>assemblyai_api_key,resource:assemblyai_region;
    "asr:deepgram"=>deepgram_api_key;
    "asr:soniox"=>soniox_api_key;
    "asr:baidu"=>baidu_api_key;
    "llm:volcengine"=>llm_volcengine_api_key,target:llm_volcengine_base_url;
    "llm:openai"=>llm_openai_api_key,target:llm_openai_base_url;
    "llm:qwen"=>llm_qwen_api_key,target:llm_qwen_base_url;
    "llm:gemini"=>llm_gemini_api_key,target:llm_gemini_base_url;
    "llm:deepseek"=>llm_deepseek_api_key,target:llm_deepseek_base_url;
    "llm:anthropic"=>llm_anthropic_api_key,target:llm_anthropic_base_url;
    "tts:volcengine"=>volc_tts_api_key,resource:volc_tts_resource_id;
    "tts:aliyun"=>aliyun_tts_api_key;
    "tts:azure"=>azure_tts_api_key,resource:azure_tts_region;
    "tts:mimo"=>mimo_tts_api_key;
}
static DEFAULTS: std::sync::LazyLock<AppSettings> = std::sync::LazyLock::new(AppSettings::default);
const SHARED: &[&str] = &[
    "asr:deepseek",
    "tts:deepseek",
    "tts:openai",
    "tts:gemini",
    "tts:assemblyai",
    "tts:deepgram",
];

pub fn speech_source(slot: &str) -> &str {
    match slot {
        "tts:openai" => "llm:openai",
        "tts:gemini" => "asr:gemini",
        "tts:assemblyai" => "asr:assemblyai",
        "tts:deepgram" => "asr:deepgram",
        "asr:deepseek" | "tts:deepseek" => "llm:deepseek",
        other => other,
    }
}

pub fn assembly_region(region: &str) -> Option<&'static str> {
    match region {
        "us" => Some("us"),
        "eu" => Some("eu"),
        _ => None,
    }
}

pub fn defaults(slot: &str) -> Access {
    DEFAULTS.access(if slot == BAILIAN { "asr:qwen" } else { slot })
}

impl Account {
    pub fn new(slot: &str) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            name: String::new(),
            slot: slot.into(),
            access: defaults(slot),
            volc_peer: None,
            revision: 1,
            has_key: false,
            has_secondary: false,
        }
    }
    pub fn for_slot(&self, slot: &str) -> Option<Access> {
        if self.slot == BAILIAN {
            return self.bailian_access(slot);
        }
        if self.slot == slot {
            return Some(self.access.clone());
        }
        if matches!(self.slot.as_str(), VOLC_ASR | VOLC_TTS) {
            return self.volc_access(slot);
        }
        let mut a = defaults(slot);
        let root = self.slot.as_str();
        let url = self.access.target.trim().trim_end_matches('/');
        let official = url == defaults(root).target.trim_end_matches('/');
        match (root, slot) {
            ("asr:openai" | "llm:openai", "asr:openai" | "llm:openai" | "tts:openai")
                if llm::is_official_openai_base_url(url) =>
            {
                a.target = self.access.target.clone()
            }
            ("asr:gemini" | "llm:gemini", "asr:gemini" | "llm:gemini" | "tts:gemini")
                if official => {}
            ("llm:deepseek", "asr:deepseek" | "tts:deepseek")
                if official
                    || url == "https://api.deepseek.com"
                    || matches!(
                        url,
                        "https://api.deepseek.com/v1"
                            | "https://api.deepseek.com:443"
                            | "https://api.deepseek.com:443/v1"
                    ) => {}
            ("asr:deepgram", "tts:deepgram") if official => {}
            ("asr:assemblyai", "tts:assemblyai") if official => {
                a.resource = self.access.resource.clone();
            }
            ("asr:mimo" | "tts:mimo", "asr:mimo" | "tts:mimo") if official => {}
            (root, _) if BAILIAN_ROUTES.contains(&root) && self.access.project.is_empty() => {
                return self.bailian_access(slot);
            }
            _ => return None,
        }
        a.key = self.access.key.clone();
        Some(a)
    }
    pub fn supports(&self, slot: &str) -> bool {
        self.for_slot(slot).is_some()
    }
    pub fn destination_changed(&self, old: &Self) -> bool {
        self.access.target != old.access.target
            || (matches!(
                self.slot.as_str(),
                "tts:azure" | "asr:google" | "asr:assemblyai"
            ) && self.access.resource != old.access.resource)
    }
    pub fn scope_changed(&self, old: &Self) -> bool {
        self.access.target != old.access.target
            || self.volc_peer != old.volc_peer
            || self.access.resource != old.access.resource
            || self.access.project != old.access.project
    }
    pub fn complete(&self) -> bool {
        (self.has_key || !self.access.key.trim().is_empty())
            && match self.slot.as_str() {
                "asr:volcengine" => {
                    (self.has_secondary || !self.access.secondary.is_empty())
                        && !self.access.resource.is_empty()
                }
                "asr:tencent" => {
                    (self.has_secondary || !self.access.secondary.is_empty())
                        && !self.access.project.is_empty()
                }
                "asr:assemblyai" => assembly_region(&self.access.resource).is_some(),
                "tts:azure" => !self.access.resource.is_empty(),
                _ => true,
            }
    }
}
#[derive(Debug, Clone, PartialEq)]
pub enum SavedRates {
    Different(Vec<(String, f32)>),
    Backup(Vec<(String, f32)>),
}

impl Services {
    pub fn get(&self, id: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.id == id)
    }
    pub fn bound(&self, slot: &str) -> Option<&Account> {
        self.get(self.bindings.get(slot)?)
    }
    pub fn public(&self) -> Self {
        let mut view = self.clone();
        for a in &mut view.accounts {
            a.has_key = !a.access.key.trim().is_empty();
            a.has_secondary = !a.access.secondary.trim().is_empty();
            a.access.key.clear();
            a.access.secondary.clear();
        }
        view.preferences.clear();
        view
    }
    pub fn remember(&mut self, task: Option<Task>, model: Model) {
        if model.account.is_empty() || model.model.is_empty() {
            return;
        }
        self.memory
            .retain(|(t, m)| *t != task || m.account != model.account || m.model != model.model);
        self.memory.push((task, model));
    }
    pub fn loses_bailian_tts(&self, a: &Account) -> bool {
        a.slot == BAILIAN
            && !a.supports("tts:aliyun")
            && self.bindings.get("tts:aliyun") == Some(&a.id)
    }
    pub fn pin(&mut self, task: Task, m: Option<Model>) {
        if let Some(old) = self.tasks.remove(&task) {
            self.remember(Some(task), old)
        }
        if let Some(m) = m {
            self.tasks.insert(task, m);
        }
    }
}
pub fn llm_slot(key: &str) -> String {
    if key.starts_with("custom:") {
        key.into()
    } else {
        format!("llm:{key}")
    }
}
macro_rules! models {
    ($($key:literal=>$model:ident,$effort:ident;)*)=>{
        impl AppSettings {
            pub fn model_for(&self,key:&str)->Model{
                let mut m=Model{account:self.services.bindings.get(&llm_slot(key)).cloned().unwrap_or_default(),provider:key.into(),..Default::default()};
                match key {
                    $($key=>{m.model=self.$model.clone();m.effort=self.$effort.clone();},)*
                    _=>if let Some(e)=self.llm_custom_endpoints.iter().find(|e|Some(e.id.as_str())==key.strip_prefix("custom:")){
                        m.model=e.model.clone();m.extra=e.extra_body.clone();m.effort=Some(e.reasoning_effort.clone());
                    }
                }
                if key=="openai"{m.tier=self.llm_openai_service_tier;}
                m
            }
            pub fn apply_model(&mut self,m:&Model)->Result<(),String>{
                let slot=llm_slot(&m.provider);
                let a=self.services.get(&m.account).and_then(|a|a.for_slot(&slot)).ok_or("Missing model connection")?;
                self.project(&slot,a);
                self.llm_provider_type=m.provider.clone();
                match m.provider.as_str(){
                    $($key=>{self.$model=m.model.clone();self.$effort=m.effort.clone();},)*
                    _=>{
                        let e=self.llm_custom_endpoints.iter_mut().find(|e|Some(e.id.as_str())==m.provider.strip_prefix("custom:")).ok_or("Missing custom endpoint")?;
                        e.model=m.model.clone();e.extra_body=m.extra.clone();e.reasoning_effort=m.effort.clone().unwrap_or_default();
                        self.llm_provider_type="custom".into();self.llm_active_custom_endpoint_id=e.id.clone();
                    }
                }
                if m.provider=="openai"{self.llm_openai_service_tier=m.tier;}
                Ok(())
            }
        }
    }
}
models! {
    "openai"=>llm_openai_model,llm_openai_reasoning_effort;
    "gemini"=>llm_gemini_model,llm_gemini_reasoning_effort;
    "volcengine"=>llm_volcengine_model,llm_volcengine_reasoning_effort;
    "qwen"=>llm_qwen_model,llm_qwen_reasoning_effort;
    "anthropic"=>llm_anthropic_model,llm_anthropic_reasoning_effort;
    "deepseek"=>llm_deepseek_model,llm_deepseek_reasoning_effort;
}
impl AppSettings {
    pub fn default_model(&self) -> Model {
        if self.llm_provider_type == "custom" {
            self.model_for(&format!("custom:{}", self.llm_active_custom_endpoint_id))
        } else {
            self.model_for(&self.llm_provider_type)
        }
    }
    /// Keep the Realtime endpoint and key on the same selected official connection.
    pub fn openai_speech(&self) -> Option<(&str, &str)> {
        let (base, key) = if let Some(a) = self.services.bound("tts:openai") {
            if !matches!(a.slot.as_str(), "llm:openai" | "asr:openai") {
                return None;
            }
            (&a.access.target, &a.access.key)
        } else if self.services.revision == 0 {
            (&self.llm_openai_base_url, &self.llm_openai_api_key)
        } else {
            return None;
        };
        llm::is_official_openai_base_url(base)
            .then(|| (base.trim().trim_end_matches('/'), key.trim()))
    }
    pub fn speech_key(&self, slot: &str) -> &str {
        if slot == "tts:openai" {
            return self.openai_speech().map_or("", |(_, key)| key);
        }
        if let Some(a) = self.services.bound(slot) {
            if a.supports(slot) {
                return &a.access.key;
            }
            return "";
        }
        if self.services.revision != 0 {
            return "";
        }
        if matches!(slot, "tts:assemblyai" | "asr:assemblyai") {
            return &self.assemblyai_api_key;
        }
        if matches!(slot, "tts:deepgram" | "asr:deepgram") {
            return &self.deepgram_api_key;
        }
        if slot == "tts:gemini" {
            return &self.gemini_api_key;
        }
        let mut a = Account::new("llm:deepseek");
        a.access = self.access("llm:deepseek");
        if a.supports(slot) {
            &self.llm_deepseek_api_key
        } else {
            ""
        }
    }
    pub fn task_settings(&self, task: Task) -> Result<std::borrow::Cow<'_, Self>, String> {
        if let Some(m) = self.services.tasks.get(&task) {
            let mut s = self.clone();
            s.apply_model(m)?;
            return Ok(std::borrow::Cow::Owned(s));
        }
        Ok(std::borrow::Cow::Borrowed(self))
    }
    fn slots(&self) -> Vec<String> {
        ROUTES
            .iter()
            .map(|s| s.to_string())
            .chain(
                self.llm_custom_endpoints
                    .iter()
                    .map(|e| format!("custom:{}", e.id)),
            )
            .collect()
    }
    // Flat fields are also accepted from older callers which directly edit
    // AppSettings. A changed target or credential never mutates a shared account.
    pub fn import_services(&mut self) {
        let legacy = self.services.revision == 0;
        for slot in self.slots() {
            let access = self.access(&slot);
            if self
                .services
                .bound(&slot)
                .and_then(|a| a.for_slot(&slot))
                .as_ref()
                == Some(&access)
            {
                continue;
            }
            // Qwen's model selects /realtime or /inference on the same official host.
            if slot == "asr:qwen"
                && let Some(id) = self.services.bindings.get(&slot)
                && let Some(a) = self
                    .services
                    .accounts
                    .iter_mut()
                    .find(|a| &a.id == id && a.slot == BAILIAN)
                && a.bailian_region() == BailianRegion::from_target(&slot, &access.target)
                && a.bailian_region().is_some()
                && a.access.project == access.project
                && a.access.key == access.key
            {
                a.access.target = access.target;
                continue;
            }
            if slot == "asr:volcengine"
                && let Some(id) = self.services.bindings.get(&slot)
                && let Some(a) = self.services.accounts.iter_mut().find(|a| &a.id == id)
            {
                if a.update_volc_asr_mode(&access) {
                    continue;
                }
            }
            self.services.bindings.remove(&slot);
            let custom = slot
                .strip_prefix("custom:")
                .and_then(|id| self.llm_custom_endpoints.iter().find(|e| e.id == id));
            if custom.is_none() && access == defaults(&slot) {
                continue;
            }
            let id = if let Some(a) = self.services.accounts.iter().find(|a| {
                legacy
                    // Flat Volcengine ASR was always the App ID + token flow.
                    // A matching token is not proof of a shared API key.
                    && !matches!(slot.as_str(), VOLC_ASR | VOLC_TTS)
                    && !access.key.trim().is_empty()
                    && a.slot != slot
                    && a.for_slot(&slot).as_ref() == Some(&access)
            }) {
                a.id.clone()
            } else {
                let mut a = Account::new(&slot);
                a.access = access;
                if let Some(e) = custom {
                    a.name = e.name.clone();
                    a.id = e.id.clone();
                }
                let id = a.id.clone();
                self.services.accounts.retain(|a| a.id != id);
                self.services.accounts.push(a);
                id
            };
            self.services.bindings.insert(slot, id);
        }
        if legacy {
            for &slot in SHARED {
                let source = speech_source(slot);
                if let Some(a) = self.services.bound(source).filter(|a| a.supports(slot)) {
                    self.services.bindings.insert(slot.into(), a.id.clone());
                }
            }
            let key = self.tts_llm_provider_key.trim();
            if !key.is_empty() && key != "follow" {
                let m = self.model_for(key);
                for t in Task::READING {
                    self.services.tasks.insert(t, m.clone());
                }
            }
            self.tts_llm_provider_key = "follow".into();
            self.services.revision = 1;
            self.services.upgrade_bailian();
        }
    }
    pub fn packed_settings(&self) -> Self {
        let mut s = self.clone();
        s.import_services();
        for slot in s.slots() {
            let mut a = s.access(&slot);
            a.key.clear();
            a.secondary.clear();
            s.project(&slot, a);
        }
        s.services.packed = true;
        s
    }
    pub fn hydrate_services(&mut self) -> Result<(), String> {
        for (slot, id) in self.services.bindings.clone() {
            let a = self
                .services
                .get(&id)
                .and_then(|a| a.for_slot(&slot))
                .ok_or("Invalid connection binding")?;
            self.project(&slot, a)
        }
        self.services.packed = false;
        Ok(())
    }
    // Only provider-specific model settings move between accounts. Never
    // serialize prompts, dictionary, connection secrets or feature switches here.
    fn switch_preferences(&mut self, slot: &str, next: &str) -> Result<(), String> {
        let shared_rate = slot
            .strip_prefix("tts:")
            .and_then(|provider| self.shared_rate_field(provider));
        let prefix = match slot {
            "asr:qwen" => "qwenAsr",
            "asr:openai" => "openaiAsr",
            "asr:google" => "googleStt",
            "asr:tencent" => "tencentAsr",
            "asr:volcengine" => "volcengine",
            "tts:volcengine" => "volcTts",
            _ if slot.starts_with("custom:") => return Ok(()),
            _ => &match slot.split_once(':') {
                Some(("asr", p)) => p.to_string(),
                Some(("tts", p)) => format!("{p}Tts"),
                Some(("llm", p)) => format!("llm{}{}", p[..1].to_uppercase(), &p[1..]),
                _ => return Err("Invalid service".into()),
            },
        };
        let old = self
            .services
            .bindings
            .get(slot)
            .cloned()
            .unwrap_or_default();
        let mut value = serde_json::to_value(&*self).map_err(|e| e.to_string())?;
        let fresh = serde_json::to_value(&*DEFAULTS).map_err(|e| e.to_string())?;
        let mut saved = BTreeMap::new();
        let new = self.services.preferences.get(&format!("{slot}/{next}"));
        for (field, v) in value.as_object_mut().unwrap() {
            let suffix = match field.strip_prefix(prefix) {
                Some(s) => s,
                None if slot == VOLC_ASR
                    && matches!(
                        field.as_str(),
                        "enableNonstream" | "enableDdc" | "endWindowSize" | "forceToSpeechTime"
                    ) =>
                {
                    field
                }
                None => continue,
            };
            if suffix.starts_with("Tts")
                || suffix.ends_with("Key")
                || suffix.ends_with("Url")
                || suffix.ends_with("Region")
                || suffix.ends_with("ResourceId")
                || suffix.ends_with("WorkspaceId")
                || suffix.ends_with("ProjectId")
                || suffix.ends_with("AppId")
                || suffix.ends_with("SecretId")
                || suffix == "Location"
                || suffix == "Volume"
                || shared_rate == Some(field.as_str())
            {
                continue;
            }
            saved.insert(field.clone(), v.clone());
            *v = new
                .and_then(|m| m.get(field))
                .unwrap_or(&fresh[field])
                .clone();
        }
        if let Some(provider) = slot.strip_prefix("tts:") {
            for (field, prefix) in [
                ("ttsTranslateVoiceOverrides", "voice/"),
                ("ttsVoicePreferences", "voices/"),
            ] {
                let overrides = value[field].as_object_mut().unwrap();
                for k in overrides
                    .keys()
                    .filter(|k| k.split([':', '/']).next() == Some(provider))
                    .cloned()
                    .collect::<Vec<_>>()
                {
                    saved.insert(format!("{prefix}{k}"), overrides.remove(&k).unwrap());
                }
                if let Some(new) = new {
                    for (k, v) in new {
                        if let Some(key) = k.strip_prefix(prefix) {
                            overrides.insert(key.into(), v.clone());
                        }
                    }
                }
            }
        }
        *self = serde_json::from_value(value).map_err(|e| e.to_string())?;
        if !old.is_empty() {
            self.services
                .preferences
                .insert(format!("{slot}/{old}"), saved);
        }
        Ok(())
    }
    // Only these fields describe playback speed. Don't sweep unrelated
    // provider parameters such as sample rates into the same policy.
    fn speech_rate(&self, provider: &str) -> Option<(&'static str, f32)> {
        Some(match provider {
            "volcengine" => ("volcTtsRate", self.volc_tts_rate),
            "aliyun" => ("aliyunTtsRate", self.aliyun_tts_rate),
            "openai" => ("openaiTtsRate", self.openai_tts_rate),
            "assemblyai" => ("assemblyaiTtsRate", self.assemblyai_tts_rate),
            "deepgram" => ("deepgramTtsRate", self.deepgram_tts_rate),
            "azure" => ("azureTtsRate", self.azure_tts_rate),
            "gemini" => ("geminiTtsRate", self.gemini_tts_rate),
            "deepseek" => ("deepseekTtsRate", self.deepseek_tts_rate),
            "mimo" => ("mimoTtsRate", self.mimo_tts_rate),
            _ => return None,
        })
    }

    fn shared_rate_field(&self, provider: &str) -> Option<&'static str> {
        let (field, _) = self.speech_rate(provider)?;
        (!matches!(self.saved_rates(provider), Some(SavedRates::Different(_)))).then_some(field)
    }

    /// Expose only account IDs and multipliers, never the other private settings.
    pub fn saved_rates(&self, provider: &str) -> Option<SavedRates> {
        let (field, current) = self.speech_rate(provider)?;
        let slot = format!("tts:{provider}");
        let bound = self.services.bindings.get(&slot);
        let mut earlier = Vec::new();
        let mut rates = Vec::new();
        for account in &self.services.accounts {
            let id = &account.id;
            let read = |key: String| {
                self.services
                    .preferences
                    .get(&key)?
                    .get(field)?
                    .as_f64()
                    .map(|x| x as f32)
            };
            if let Some(old) = read(format!("rate-backup:{provider}/{id}")) {
                earlier.push((id.clone(), old));
            }
            // A saved copy for the active account may predate the last edit.
            let rate = if Some(id) == bound {
                Some(current)
            } else {
                read(format!("{slot}/{id}"))
            };
            if let Some(rate) = rate {
                rates.push((id.clone(), rate));
            }
        }
        if rates.iter().any(|(_, rate)| *rate != current) {
            Some(SavedRates::Different(rates))
        } else if !earlier.is_empty() {
            Some(SavedRates::Backup(earlier))
        } else {
            None
        }
    }

    pub fn prepare_rate_edit(&mut self, provider: &str) {
        // Equal legacy copies must not look like a conflict after a speed edit.
        if let Some(field) = self.shared_rate_field(provider) {
            let prefix = format!("tts:{provider}/");
            for (key, values) in &mut self.services.preferences {
                if key.starts_with(&prefix) {
                    values.remove(field);
                }
            }
        }
    }

    pub fn change_rate_policy(
        &mut self,
        provider: &str,
        expected: &SavedRates,
    ) -> Result<(), String> {
        if self.tts_provider_type != provider
            || self.saved_rates(provider).as_ref() != Some(expected)
        {
            return Err("Playback settings changed".into());
        }
        let (field, _) = self.speech_rate(provider).unwrap();
        let slot = format!("tts:{provider}");
        match expected {
            SavedRates::Different(values) => {
                for (id, rate) in values {
                    self.services
                        .preferences
                        .entry(format!("rate-backup:{provider}/{id}"))
                        .or_default()
                        .insert(field.into(), (*rate).into());
                    if let Some(p) = self.services.preferences.get_mut(&format!("{slot}/{id}")) {
                        p.remove(field);
                    }
                }
            }
            SavedRates::Backup(values) => {
                for (id, rate) in values {
                    self.services
                        .preferences
                        .remove(&format!("rate-backup:{provider}/{id}"));
                    self.services
                        .preferences
                        .entry(format!("{slot}/{id}"))
                        .or_default()
                        .insert(field.into(), (*rate).into());
                    if self.services.bindings.get(&slot) == Some(id) {
                        let mut value = serde_json::to_value(&*self).map_err(|e| e.to_string())?;
                        value[field] = (*rate).into();
                        *self = serde_json::from_value(value).map_err(|e| e.to_string())?;
                    }
                }
            }
        }
        self.services.revision += 1;
        Ok(())
    }

    pub fn bind(&mut self, slot: &str, id: &str) -> Result<(), String> {
        if self.services.bindings.get(slot).map(String::as_str) == Some(id) {
            return Ok(());
        }
        let access = if id.is_empty() {
            defaults(slot)
        } else {
            self.services
                .get(id)
                .filter(|a| a.complete())
                .and_then(|a| a.for_slot(slot))
                .ok_or("Missing or incompatible connection")?
        };
        self.switch_preferences(slot, id)?;
        self.project(slot, access);
        if slot == VOLC_TTS && self.services.get(id).is_some_and(Account::legacy_volc) {
            self.volc_tts_model = super::SeedTtsModel::V2;
        }
        if id.is_empty() {
            self.services.bindings.remove(slot);
        } else {
            self.services.bindings.insert(slot.into(), id.into());
        }
        self.services.revision += 1;
        Ok(())
    }
    fn reset_private_resources(&mut self, id: &str) {
        let bound = |slot: &str| self.services.bindings.get(slot).is_some_and(|v| v == id);
        if bound("asr:qwen") {
            self.qwen_asr_vocabulary_id.clear()
        }
        if bound("tts:azure") {
            self.azure_tts_voice.clone_from(&DEFAULTS.azure_tts_voice)
        }
        if bound("tts:aliyun") {
            self.aliyun_tts_voice_qwen_audio4
                .clone_from(&DEFAULTS.aliyun_tts_voice_qwen_audio4);
            self.aliyun_tts_voice_cosy_voice
                .clone_from(&DEFAULTS.aliyun_tts_voice_cosy_voice);
            self.aliyun_tts_voice_cosy_voice_v35
                .clone_from(&DEFAULTS.aliyun_tts_voice_cosy_voice_v35);
        }
        if bound("tts:volcengine") {
            self.volc_tts_speaker.clone_from(&DEFAULTS.volc_tts_speaker);
            self.volc_tts_speaker_v3
                .clone_from(&DEFAULTS.volc_tts_speaker_v3);
        }
        self.tts_voice_preferences.retain(|key, _| {
            let vendor = key.split(':').next().unwrap();
            !matches!(vendor, "azure" | "aliyun" | "volcengine") || !bound(&format!("tts:{vendor}"))
        });
        self.tts_translate_voice_overrides.retain(|key, _| {
            let vendor = key.split(':').next().unwrap();
            !matches!(vendor, "azure" | "aliyun" | "volcengine") || !bound(&format!("tts:{vendor}"))
        });
        for (k, fields) in &mut self.services.preferences {
            if k.ends_with(&format!("/{id}")) {
                fields.retain(|key, _| {
                    !key.starts_with("voice/")
                        && !key.starts_with("voices/")
                        && !key.contains("TtsVoice")
                        && !key.contains("TtsSpeaker")
                        && !key.ends_with("VocabularyId")
                });
            }
        }
    }
    pub fn save_account(&mut self, mut a: Account) -> Result<(), String> {
        a.has_key = false;
        a.has_secondary = false;
        if a.volc_peer.is_some()
            && a.volc_access(if a.legacy_volc() { VOLC_TTS } else { VOLC_ASR })
                .is_none()
        {
            return Err("Invalid Doubao speech resource".into());
        }
        if a.slot == BAILIAN {
            if a.bailian_region().is_none() {
                return Err("Invalid Bailian endpoint".into());
            }
            if !valid_workspace(&a.access.project) && !a.access.project.is_empty() {
                return Err("Invalid Bailian workspace ID".into());
            }
        }
        if (a.slot.starts_with("custom") || !defaults(&a.slot).target.is_empty())
            && self
                .services
                .get(&a.id)
                .is_none_or(|old| a.access.target != old.access.target)
        {
            let url = a.access.target.trim();
            if !(url.starts_with("https://")
                || url.starts_with("http://")
                || url.starts_with("wss://")
                || url.starts_with("ws://"))
                || url.contains('@')
                || url.contains('#')
            {
                return Err("Invalid service URL".into());
            }
        }
        if let Some(old) = self.services.get(&a.id) {
            if a.revision != old.revision || old.slot != a.slot {
                return Err("Connection changed".into());
            }
            let detach_tts = self.services.loses_bailian_tts(&a);
            if a.destination_changed(old)
                && (a.access.key.trim().is_empty()
                    || (!old.access.secondary.is_empty() && a.access.secondary.trim().is_empty()))
            {
                return Err("Re-enter credentials for the new destination".into());
            }
            if self.services.bindings.iter().any(|(slot, id)| {
                id == &a.id && !(detach_tts && slot == "tts:aliyun") && !a.supports(slot)
            }) || self
                .services
                .tasks
                .values()
                .any(|m| m.account == a.id && !a.supports(&llm_slot(&m.provider)))
            {
                return Err("Incompatible connection destination".into());
            }
            if a.access.key.is_empty() {
                a.access.key = old.access.key.clone()
            }
            if a.access.secondary.is_empty() {
                a.access.secondary = old.access.secondary.clone()
            }
            if a.scope_changed(old) && old.complete() && !a.complete() {
                return Err("Incomplete credentials".into());
            }
            let rotating = a.access.key != old.access.key
                || a.access.secondary != old.access.secondary
                || a.destination_changed(old)
                || if a.legacy_volc() {
                    a.volc_peer != old.volc_peer
                } else {
                    a.access.resource != old.access.resource
                };
            let workspace_changed = a.access.project != old.access.project;
            a.revision += 1;
            if let Some(e) = self.llm_custom_endpoints.iter_mut().find(|e| e.id == a.id) {
                e.name = a.name.clone();
            }
            let id = a.id.clone();
            if rotating {
                self.reset_private_resources(&id)
            } else if workspace_changed {
                // Bailian TTS uses the regional key, not the ASR workspace.
                if self.services.bindings.get("asr:qwen") == Some(&id) {
                    self.qwen_asr_vocabulary_id.clear();
                }
                if let Some(prefs) = self.services.preferences.get_mut(&format!("asr:qwen/{id}")) {
                    prefs.remove("qwenAsrVocabularyId");
                }
            }
            if detach_tts {
                self.bind("tts:aliyun", "")?;
            }
            *self
                .services
                .accounts
                .iter_mut()
                .find(|x| x.id == id)
                .unwrap() = a;
        } else {
            if a.legacy_volc() {
                return Err("New Doubao speech connections require an API key".into());
            }
            if !a.complete() {
                return Err("Incomplete credentials".into());
            }
            if a.slot == "custom" {
                a.slot = format!("custom:{}", a.id);
                self.llm_custom_endpoints.push(CustomLlmEndpoint {
                    id: a.id.clone(),
                    name: a.name.clone(),
                    base_url: a.access.target.clone(),
                    api_mode: a.access.resource.clone(),
                    api_key: a.access.key.clone(),
                    model: String::new(),
                    reasoning_effort: String::new(),
                    extra_body: String::new(),
                });
                self.services.bindings.insert(a.slot.clone(), a.id.clone());
            }
            self.services.accounts.push(a);
        }
        self.services.revision += 1;
        self.hydrate_services()
    }
    pub fn remove_account(&mut self, id: &str, delete: bool) -> Result<(), String> {
        let a = self
            .services
            .accounts
            .iter_mut()
            .find(|a| a.id == id)
            .ok_or("Unknown connection")?;
        a.access.key.clear();
        a.access.secondary.clear();
        a.revision += 1;
        self.reset_private_resources(id);
        self.services.revision += 1;
        if delete {
            let slots = self
                .services
                .bindings
                .iter()
                .filter(|(_, v)| *v == id)
                .map(|(k, _)| k.clone())
                .collect::<Vec<_>>();
            for slot in slots {
                self.bind(&slot, "")?;
            }
            self.services.accounts.retain(|a| a.id != id);
            self.services.memory.retain(|(_, m)| m.account != id);
            self.services
                .preferences
                .retain(|k, _| !k.ends_with(&format!("/{id}")));
            self.llm_custom_endpoints.retain(|e| e.id != id);
            // Retain an explicit broken pin. Never silently follow another account.
            for m in self.services.tasks.values_mut().filter(|m| m.account == id) {
                m.account.clear();
                m.extra.clear();
            }
        }
        self.hydrate_services()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn same_model_different_accounts_and_parameters_survive_rotation() {
        let mut s = AppSettings {
            llm_provider_type: "openai".into(),
            llm_openai_api_key: "first".into(),
            ..Default::default()
        };
        s.import_services();
        let original = s.default_model();
        let mut a = Account::new("asr:openai");
        a.access.key = "second".into();
        s.save_account(a.clone()).unwrap();
        let mut m = original.clone();
        m.account = a.id.clone();
        m.effort = Some("high".into());
        m.tier = OpenAiServiceTier::Fast;
        s.services.pin(Task::Translate, Some(m.clone()));
        s.llm_openai_model = "new-default".into();
        assert_eq!(
            s.task_settings(Task::Polish).unwrap().llm_openai_model,
            "new-default"
        );
        assert_eq!(
            s.task_settings(Task::Translate).unwrap().llm_openai_api_key,
            "second"
        );
        a.access.key = "replacement".into();
        s.save_account(a.clone()).unwrap();
        let t = s.task_settings(Task::Translate).unwrap();
        assert_eq!(t.llm_openai_api_key, "replacement");
        assert_eq!(t.llm_openai_service_tier, OpenAiServiceTier::Fast);
        assert_eq!(t.llm_openai_model, original.model);
        assert_eq!(s.llm_openai_api_key, "first");
        s.remove_account(&a.id, true).unwrap();
        assert!(s.task_settings(Task::Translate).is_err());
        s.services.pin(Task::Translate, None);
        assert_eq!(
            s.task_settings(Task::Translate).unwrap().llm_openai_api_key,
            "first"
        );
    }
    #[test]
    fn sharing_requires_compatible_products_scopes_and_exact_targets() {
        let mut s = AppSettings {
            llm_qwen_api_key: "same".into(),
            funasr_api_key: "same".into(),
            qwen_asr_api_key: "same".into(),
            aliyun_tts_api_key: "same".into(),
            ..Default::default()
        };
        s.import_services();
        assert_eq!(s.services.accounts.len(), 1);
        let mut q = Account::new("asr:qwen");
        q.access.target = q.access.target.replace("dashscope.", "dashscope-intl.");
        assert!(q.supports("llm:qwen") && !q.supports("tts:aliyun"));
        q.access.project = "private".into();
        assert!(!q.supports("llm:qwen"));
        for (from, to) in [
            ("llm:openai", "tts:openai"),
            ("asr:openai", "tts:openai"),
            ("llm:openai", "asr:openai"),
            ("llm:deepseek", "tts:deepseek"),
            ("asr:mimo", "tts:mimo"),
            ("asr:deepgram", "tts:deepgram"),
            ("llm:gemini", "asr:gemini"),
            ("llm:gemini", "tts:gemini"),
        ] {
            let mut a = Account::new(from);
            assert!(a.supports(to));
            a.access.target = "https://relay.invalid/v1".into();
            assert!(!a.supports(to));
        }
        let mut gateway = Account::new(VOLC_ASR);
        gateway.access.target = "wss://relay.example/asr".into();
        assert!(!gateway.supports(VOLC_TTS));
    }
    #[test]
    fn changing_destination_never_forwards_saved_keys_or_breaks_a_shared_route() {
        let mut s = AppSettings {
            llm_openai_api_key: "shared".into(),
            openai_asr_api_key: "shared".into(),
            ..Default::default()
        };
        s.import_services();
        let mut a = s.services.public().accounts[0].clone();
        let other = if a.slot == "llm:openai" {
            "asr:openai"
        } else {
            "llm:openai"
        };
        a.access.target = "https://example.invalid/v1".into();
        assert!(s.save_account(a.clone()).is_err());
        a.access.key = "new".into();
        assert!(s.save_account(a.clone()).is_err());
        assert_eq!(s.openai_asr_api_key, "shared");
        assert_eq!(s.llm_openai_api_key, "shared");
        s.bind(other, "").unwrap();
        // Reading still references this official connection.
        assert_eq!(s.speech_key("tts:openai"), "shared");
        assert!(s.save_account(a.clone()).is_err());
        s.bind("tts:openai", "").unwrap();
        a.access.key.clear();
        assert!(s.save_account(a.clone()).is_err());
        a.access.key = "new".into();
        s.save_account(a.clone()).unwrap();
        assert_eq!(s.access(&a.slot), a.access);
    }

    #[test]
    fn legacy_rates_are_opt_in_reversible_and_do_not_merge_voices() {
        let mut s = AppSettings {
            tts_provider_type: "openai".into(),
            openai_tts_rate: 0.65,
            openai_tts_volume: 0.7,
            ..Default::default()
        };
        let mut ids = vec![];
        for key in ["a", "b"] {
            let mut account = Account::new("llm:openai");
            account.access.key = key.into();
            ids.push(account.id.clone());
            s.save_account(account).unwrap();
        }
        let switch = |s: &mut AppSettings, i: usize| s.bind("tts:openai", &ids[i]).unwrap();
        switch(&mut s, 0);
        s.openai_tts_voice = "cedar".into();
        s.tts_voice_preferences
            .entry("openai".into())
            .or_default()
            .summaries
            .insert("ja".into(), "marin".into());
        s.tts_voice_preferences
            .entry("openai".into())
            .or_default()
            .speeds
            .entry("cedar".into())
            .or_default()
            .general = Some(120);
        switch(&mut s, 1);
        assert!(!s.tts_voice_preferences.contains_key("openai"));
        assert_eq!(s.openai_tts_rate, 0.65);
        s.openai_tts_voice = "echo".into();
        switch(&mut s, 0);
        s.services
            .preferences
            .get_mut(&format!("tts:openai/{}", ids[1]))
            .unwrap()
            .insert("openaiTtsRate".into(), 0.55.into());
        let original = s.saved_rates("openai").unwrap();
        switch(&mut s, 1);
        assert_eq!(s.openai_tts_rate, 0.55);
        assert_eq!(s.openai_tts_voice, "echo");
        switch(&mut s, 0);
        assert_eq!(s.openai_tts_rate, 0.65);
        s.change_rate_policy("openai", &original).unwrap();
        assert!(s.change_rate_policy("openai", &original).is_err());
        switch(&mut s, 1);
        assert_eq!(s.openai_tts_rate, 0.65);
        assert_eq!(s.openai_tts_voice, "echo");
        let backup = s.saved_rates("openai").unwrap();
        assert!(matches!(backup, SavedRates::Backup(_)));
        s.change_rate_policy("openai", &backup).unwrap();
        assert_eq!(s.openai_tts_rate, 0.55);
        switch(&mut s, 0);
        assert_eq!(s.openai_tts_rate, 0.65);
        assert_eq!(s.openai_tts_voice, "cedar");
        assert_eq!(s.tts_voice_preferences["openai"].summaries["ja"], "marin");
        assert_eq!(
            s.tts_voice_preferences["openai"].speeds["cedar"].general,
            Some(120)
        );
        assert_eq!(s.openai_tts_volume, 0.7);
    }

    #[test]
    fn switching_speech_connections_keeps_local_playback_speed() {
        let mut settings = AppSettings {
            gemini_tts_rate: 0.625,
            mimo_tts_rate: 0.4,
            deepseek_tts_rate: 0.75,
            ..Default::default()
        };
        for (slot, product) in [
            ("tts:gemini", "llm:gemini"),
            ("tts:mimo", "tts:mimo"),
            ("tts:deepseek", "llm:deepseek"),
        ] {
            let mut account = Account::new(product);
            account.access.key = "fixture".into();
            settings.save_account(account.clone()).unwrap();
            settings.bind(slot, &account.id).unwrap();
            assert_eq!(settings.gemini_tts_rate, 0.625);
            assert_eq!(settings.mimo_tts_rate, 0.4);
            assert_eq!(settings.deepseek_tts_rate, 0.75);
        }
    }

    #[test]
    fn rotating_bailian_credentials_detaches_the_private_qwen4_voice() {
        let mut s = AppSettings {
            aliyun_tts_api_key: "key-a".into(),
            aliyun_tts_voice_qwen_audio4: "private-voice".into(),
            ..Default::default()
        };
        s.import_services();
        let id = &s.services.bindings["tts:aliyun"];
        let mut account = s.services.get(id).unwrap().clone();
        assert_eq!(s.aliyun_tts_voice_qwen_audio4, "private-voice");
        account.access.key = "key-b".into();
        s.save_account(account).unwrap();
        assert_eq!(
            s.aliyun_tts_voice_qwen_audio4,
            DEFAULTS.aliyun_tts_voice_qwen_audio4
        );
    }

    #[test]
    fn account_specific_private_resources_are_not_copied_on_switch() {
        let mut s = AppSettings {
            qwen_asr_api_key: "key-a".into(),
            qwen_asr_vocabulary_id: "private".into(),
            ..Default::default()
        };
        s.import_services();
        let old = s.services.bindings["asr:qwen"].clone();
        let mut b = Account::new("llm:qwen");
        b.access.key = "key-b".into();
        s.save_account(b.clone()).unwrap();
        s.bind("asr:qwen", &b.id).unwrap();
        assert!(s.qwen_asr_vocabulary_id.is_empty());
        s.bind("asr:qwen", &old).unwrap();
        assert_eq!(s.qwen_asr_vocabulary_id, "private");
        assert_eq!(s.qwen_asr_api_key, "key-a");
    }
}
