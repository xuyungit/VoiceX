//! Lab adapter for the shared recognition clients. No app handle,
//! audio device or database is held by the network task.
use crate::i18n::tr;
use crate::{Bus, Event, dictation::Job, runtime, trace};
use crossbeam_channel::Sender;
use tokio::sync::mpsc;
use tokio_util::sync::{CancellationToken, DropGuard};
use voicex_core::{local_asr::Audio, settings::AppSettings};
pub mod batch;
pub(crate) fn display_error(provider: AsrProviderType, reason: &str) -> String {
    if file_request::timed_out(reason) {
        return tr("请求超时，请重试").into();
    }
    failure_text(AsrFailure::from_raw_reason(
        provider,
        AsrPhase::Finalizing,
        reason,
    ))
}
// Keep the shared classifier and expose only the safe failure category.
pub(crate) fn failure_text(failure: AsrFailure) -> String {
    crate::connection_check::asr_failure(&failure);
    if failure.technical_message == "unsupported ASR language or hint" {
        return tr_format!(
            "{} 的语言或语言提示与当前模型不匹配，请在语音识别设置中重新选择。",
            "{} does not support the selected language or hints for this model. Update Speech Recognition settings.",
            failure.provider.display_name()
        );
    }
    if failure.provider == AsrProviderType::Deepgram
        && failure.technical_message.contains("keyterm limit exceeded")
    {
        return tr("Deepgram 热词超限，请精简词典或关闭此服务的词典开关后重试。").into();
    }
    if failure.provider == AsrProviderType::TinyAsr {
        return tr(tiny_asr::message(&failure.technical_message)).into();
    }
    if failure.provider == AsrProviderType::QwenMlx {
        return if !qwen_mlx::ready() {
            tr(qwen_mlx::UNAVAILABLE).into()
        } else {
            tr("MLX 本地识别失败，请重试或切换识别服务。").into()
        };
    }
    if failure.provider == AsrProviderType::XAsr
        && failure.technical_message.contains("model_corrupt")
    {
        return tr(x_asr::CORRUPT_MESSAGE).into();
    }
    if failure.provider == AsrProviderType::XAsr
        && matches!(
            failure.kind,
            AsrFailureKind::NetworkTransient
                | AsrFailureKind::Protocol
                | AsrFailureKind::Unknown
                | AsrFailureKind::ProviderUnavailable
        )
    {
        return tr("X-ASR 本地识别失败，请检查模型和引擎，或重新下载。").into();
    }
    if !crate::i18n::english() {
        return failure.display_message;
    }
    let provider = match failure.provider {
        AsrProviderType::Baidu => "Baidu ASR",
        AsrProviderType::Tencent => "Tencent Cloud ASR",
        provider => provider.display_name(),
    };
    let connecting = matches!(failure.phase, AsrPhase::Connect | AsrPhase::Handshake);
    let detail = if failure.is_proxy_error() {
        "Check your system proxy settings and authentication."
    } else {
        match failure.kind {
            AsrFailureKind::Auth => {
                "Authentication failed. Check your API key and account settings."
            }
            AsrFailureKind::Config => "Invalid configuration. Check your settings.",
            AsrFailureKind::RateLimited => "Too many requests. Try again later.",
            AsrFailureKind::AudioLimitExceeded => "Recording exceeds the size or duration limit.",
            AsrFailureKind::AudioFile => {
                "Cannot process the recording. Check file access and format."
            }
            AsrFailureKind::EmptyResult => {
                "No speech detected. Check the recording or try another model."
            }
            AsrFailureKind::FinalTranscriptTimeout => {
                "No final transcript received. Retry or switch models."
            }
            AsrFailureKind::ProviderUnavailable if connecting => {
                "Service unavailable. Recognition could not start."
            }
            AsrFailureKind::ProviderUnavailable => "Service unavailable. Recognition stopped.",
            AsrFailureKind::NetworkTransient if connecting => {
                "Connection failed. Recognition could not start."
            }
            AsrFailureKind::NetworkTransient => "Connection lost. Recognition stopped.",
            AsrFailureKind::Protocol => "Invalid response. Try again later.",
            AsrFailureKind::Unsupported => "Recognition mode unavailable.",
            AsrFailureKind::Unknown => "Recognition failed. Try again later.",
        }
    };
    format!("{provider} · {detail}")
}
pub mod local;
pub mod providers;
pub mod retry;
use providers::{Engine, Profile};
pub(crate) use qwen_batch::qwen_audio_batch_model as needs_workspace;

pub use voicex_desktop::asr::*;
use voicex_desktop::audio::chunker;
pub fn batch_models() -> impl Iterator<Item = &'static str> {
    models::choices("qwen", "batch")
}
pub fn realtime_models() -> impl Iterator<Item = &'static str> {
    models::choices("qwen", "realtime")
}
pub use funasr_client::qwen_uses_inference_protocol as inference;
pub fn message(model: &str) -> bool {
    models::qwen_audio_protocol(model) == Some(models::QwenAudioProtocol::Message)
}
mod realtime;
pub mod volcengine;
use realtime::Realtime;

use qwen_client::QwenRealtimeConfig;

// The original realtime client handles this model. The Qwen Audio family
// uses DashScope's run-task protocol.
#[cfg(test)]
pub(crate) const MODEL: &str = "qwen3-asr-flash-realtime";
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Region {
    #[default]
    Beijing,
    Singapore,
    Custom,
}
impl Region {
    const BUILTIN: [Self; 2] = [Self::Beijing, Self::Singapore];

    // A legacy region can still be displayed, but only the two built-in
    // regions are selectable. The UI never takes an endpoint string.
    pub fn choices(self) -> impl Iterator<Item = (String, Self)> {
        Self::BUILTIN
            .into_iter()
            .chain((self == Self::Custom).then_some(Self::Custom))
            .map(|r| (r.title().to_owned(), r))
    }

    pub fn from_url(url: &str) -> Self {
        let normalized = url.replace("/api-ws/v1/inference", "/api-ws/v1/realtime");
        Self::BUILTIN
            .into_iter()
            .find(|r| r.url() == normalized)
            .unwrap_or(Self::Custom)
    }

    fn model_endpoint(self, model: &str, custom: &str) -> String {
        if self == Self::Custom {
            custom.trim().to_owned()
        } else if inference(model) {
            self.inference_url()
        } else {
            self.url().into()
        }
    }

    pub fn inference_url(self) -> String {
        self.url().replace("/realtime", "/inference")
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Beijing => tr("北京 - 中国内地"),
            Self::Singapore => tr("新加坡 - 国际"),
            Self::Custom => tr("自定义地址"),
        }
    }
    pub fn url(self) -> &'static str {
        match self {
            Self::Beijing => "wss://dashscope.aliyuncs.com/api-ws/v1/realtime",
            Self::Singapore => "wss://dashscope-intl.aliyuncs.com/api-ws/v1/realtime",
            Self::Custom => "",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Mode {
    #[default]
    Realtime,
    Refine,
    Batch,
}
impl Mode {
    pub fn title(self) -> &'static str {
        match self {
            Self::Realtime => tr("千问实时"),
            Self::Refine => tr("千问实时 + 精修"),
            Self::Batch => tr("千问批处理"),
        }
    }
}
#[derive(Clone)]
pub struct Options {
    pub model: String,
    pub endpoint: String,
    pub native_polish: bool,
    pub pickup_scene: models::QwenPickupScene,
    pub context: bool,
    pub dictionary: bool,
    pub weight: u32,
    pub vocabulary: String,
    pub punctuation: bool,
    pub silence: u32,
    pub heartbeat: bool,
}
pub fn dictionary_entries(text: &str) -> Vec<String> {
    config::dictionary_words(text, true)
}

fn dictionary_enabled(s: &AppSettings, provider: &str) -> bool {
    config::dictionary_preference(s, provider).unwrap_or(false)
}
impl From<&AppSettings> for Options {
    fn from(s: &AppSettings) -> Self {
        Self {
            model: s.qwen_asr_model.clone(),
            endpoint: s.qwen_asr_ws_url.clone(),
            native_polish: s.qwen_asr_native_polish,
            pickup_scene: s.qwen_asr_pickup_scene,
            context: s.enable_asr_context,
            dictionary: dictionary_enabled(s, "qwen"),
            weight: s.qwen_asr_hotword_weight,
            vocabulary: s.qwen_asr_vocabulary_id.clone(),
            punctuation: s.qwen_asr_semantic_punctuation_enabled,
            silence: s.qwen_asr_max_sentence_silence_ms,
            heartbeat: s.qwen_asr_heartbeat,
        }
    }
}
impl Default for Options {
    fn default() -> Self {
        Self::from(&AppSettings::default())
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Service {
    #[default]
    Local,
    Qwen,
    Volcengine,
    Provider(Engine),
}
pub fn connection_slot(service: Service) -> Option<String> {
    (!service.local()).then(|| format!("asr:{}", service.id()))
}

impl Service {
    fn id(self) -> &'static str {
        match self {
            Self::Volcengine => "volcengine",
            Self::Qwen => "qwen",
            Self::Local => Engine::Transcribe.id(),
            Self::Provider(engine) => engine.id(),
        }
    }
    pub fn all() -> impl Iterator<Item = Self> {
        std::iter::once(Self::Volcengine).chain(
            Engine::ALL
                .iter()
                .copied()
                .filter(|e| *e != Engine::QwenMlx || qwen_mlx::supported())
                .filter(|e| *e != Engine::QwenLocal || managed_models::supported())
                .filter(|e| *e != Engine::XAsr || x_asr::supported())
                .flat_map(|e| {
                    std::iter::once(Self::Provider(e))
                        .chain((e == Engine::Fun).then_some(Self::Qwen))
                }),
        )
    }
    pub fn managed(self) -> bool {
        matches!(self, Self::Provider(engine) if engine.managed())
    }
    pub fn local(self) -> bool {
        matches!(self, Self::Local) || matches!(self,Self::Provider(e) if e.local())
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Local => Engine::Transcribe.label(),
            Self::Provider(e) => e.label(),
            Self::Qwen => tr("Qwen Realtime ASR (通义千问)"),
            Self::Volcengine => tr("Volcengine Doubao (豆包)"),
        }
    }
}

#[derive(Clone)]
pub enum Change {
    Local,
    Qwen(Qwen),
    Volcengine(volcengine::Draft),
    Provider(Profile),
}
impl Change {
    pub fn apply(self, s: &mut AppSettings) -> Result<(), String> {
        match self {
            Self::Local => select(s, None),
            Self::Qwen(change) => select(s, Some(change)),
            Self::Volcengine(change) => change.apply(s),
            Self::Provider(change) => change.apply(s),
        }
    }
}

// Captured before the device opens. The worker checks this again before
// sending audio, including when a batch waits for microphone release.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Route {
    #[default]
    Local,
    Qwen(Mode),
    Volcengine(AsrPipelineMode),
    Provider(Engine, AsrPipelineMode),
}
impl Route {
    fn resolve(s: &AppSettings) -> (Self, Mode, Region, volcengine::Options, bool) {
        let region = Region::from_url(&s.qwen_asr_ws_url);
        let supported = region != Region::Custom || custom_endpoint(&s.qwen_asr_ws_url);
        let batch = s.qwen_asr_recognition_mode == "batch";
        let mode = if batch {
            Mode::Batch
        } else if s.qwen_asr_post_recording_refine {
            Mode::Refine
        } else {
            Mode::Realtime
        };
        let volc = volcengine::Options::from(s);
        // The legacy defaults name Volcengine even in a fresh, credential-free Lab.
        let route = match s.asr_provider_type.as_str() {
            "volcengine"
                if !crate::profile::DAILY && !volc.has_app && !volc.has_access && {
                    let fresh = AppSettings::default();
                    volc.url == fresh.asr_ws_url
                        && volc.resource == fresh.asr_resource_id
                        && s.enable_nonstream == fresh.enable_nonstream
                } =>
            {
                Route::Local
            }
            "volcengine" => Route::Volcengine(volc.mode),
            "qwen" => Route::Qwen(mode),
            id => match Engine::from_id(id) {
                Some(engine) => Route::Provider(engine, AsrConfig::from(s).pipeline_mode()),
                None => Route::Local,
            },
        };
        (
            route,
            mode,
            region,
            volc,
            supported && !s.qwen_asr_api_key.trim().is_empty(),
        )
    }

    fn validate(self, s: &AppSettings) -> Result<(), String> {
        let invalid = || tr("请检查实时识别配置和凭证").to_owned();
        match self {
            Route::Local if s.asr_provider_type != "volcengine" => {
                Err(tr("无法读取识别配置").into())
            }
            Route::Volcengine(_) => {
                let single = s.services.volc_asr_uses_api_key();
                if !custom_endpoint(&s.asr_ws_url)
                    || (single && !voicex_core::settings::services::volc_official(&s.asr_ws_url))
                    || [&s.asr_access_key, &s.asr_resource_id]
                        .into_iter()
                        .chain((!single).then_some(&s.asr_app_key))
                        .any(|v| {
                            v.trim().is_empty() || !v.trim().bytes().all(|b| b.is_ascii_graphic())
                        })
                {
                    return Err(invalid());
                }
                Ok(())
            }
            Route::Qwen(mode) => {
                if !matches!(s.qwen_asr_recognition_mode.as_str(), "realtime" | "batch")
                    || s.qwen_asr_api_key.trim().is_empty()
                {
                    return Err(invalid());
                }
                Qwen {
                    options: s.into(),
                    mode,
                    batch_model: s.qwen_asr_batch_model.clone(),
                    workspace: s.qwen_asr_workspace_id.clone(),
                    region: Region::from_url(&s.qwen_asr_ws_url),
                    ..Default::default()
                }
                .validate_endpoints()
            }
            Route::Provider(Engine::QwenMlx, _) => providers::validate_mlx(s),
            Route::Provider(Engine::XAsr, _) => providers::validate_x_asr(s),
            Route::Provider(engine, _) if !engine.managed() => {
                providers::validate_shared_key(s)?;
                AsrConfig::from(s)
                    .validate_for_recognition(AsrPhase::Connect)
                    .map_err(failure_text)
            }
            _ => Ok(()),
        }
    }

    pub fn service(self) -> Service {
        match self {
            Self::Local => Service::Local,
            Self::Qwen(_) => Service::Qwen,
            Self::Volcengine(_) => Service::Volcengine,
            Self::Provider(e, _) => Service::Provider(e),
        }
    }
    pub fn uses_transcribe(self) -> bool {
        matches!(self, Self::Local | Self::Provider(Engine::Transcribe, _))
    }
    pub fn file_batch(self) -> bool {
        matches!(
            self,
            Self::Qwen(Mode::Batch)
                | Self::Volcengine(AsrPipelineMode::Batch)
                | Self::Provider(_, AsrPipelineMode::Batch)
        )
    }
    pub fn streaming(self) -> bool {
        self != Self::Local && !self.file_batch()
    }
    pub fn refine(self) -> bool {
        matches!(
            self,
            Self::Qwen(Mode::Refine) | Self::Provider(_, AsrPipelineMode::RealtimeWithFinalPass)
        )
    }
    pub fn title(self) -> &'static str {
        match self {
            Self::Local => Service::Local.label(),
            Self::Provider(e, _) => e.label(),
            Self::Qwen(mode) => mode.title(),
            Self::Volcengine(AsrPipelineMode::Realtime) => tr("火山引擎实时"),
            Self::Volcengine(AsrPipelineMode::RealtimeWithFinalPass) => {
                tr("火山引擎实时 + 原生双阶段")
            }
            Self::Volcengine(AsrPipelineMode::Batch) => tr("火山引擎整段识别"),
        }
    }
}
pub struct Preferences {
    pub configured: Vec<Service>,
    pub profiles: Vec<Profile>,
    pub active_model: String,
    pub config_error: Option<String>,
    local_model: Option<String>,
    pub options: Options,
    pub has_words: bool,
    pub mode: Mode,
    pub batch_model: String,
    pub workspace: String,
    pub route: Route,
    pub volc: volcengine::Options,
    #[cfg(test)]
    pub has_key: bool,
    pub region: Region,
    pub language: String,
}
impl Preferences {
    pub fn selected_service(&self) -> Service {
        match self.route.service() {
            Service::Local => Service::Provider(Engine::Transcribe),
            service => service,
        }
    }
    pub fn preflight_error(&self) -> Option<String> {
        if self.config_error.is_some() {
            return self.config_error.clone();
        }
        if matches!(self.route, Route::Provider(Engine::QwenMlx, _)) {
            return (!qwen_mlx::ready()).then(|| tr(qwen_mlx::UNAVAILABLE).into());
        }
        if matches!(self.route, Route::Provider(Engine::TinyAsr, _)) {
            return tiny_asr::check_ready(self.local_model.as_deref()?)
                .err()
                .map(|e| tr(tiny_asr::message(&e)).to_owned());
        }
        if matches!(self.route, Route::Provider(Engine::XAsr, _)) {
            return x_asr::check_ready().err().map(|error| {
                if error == "model_corrupt" {
                    tr(x_asr::CORRUPT_MESSAGE).into()
                } else if crate::i18n::english() {
                    "Check the X-ASR model and runtime in Speech Recognition settings.".into()
                } else {
                    x_asr::message(&error)
                }
            });
        }
        let id = self.local_model.as_ref()?;
        let qwen = matches!(self.route, Route::Provider(Engine::QwenLocal, _));
        let result = if qwen {
            managed_models::ManagedModels::global().and_then(|m| m.check_ready(id))
        } else {
            transcribe_models::TranscribeModels::global().and_then(|m| m.check_ready(id))
        };
        result.err().map(|e| {
            if crate::i18n::english() {
                "Local ASR is not ready. Check the selected model and engine.".into()
            } else if qwen {
                managed_models::recognition_error_message(&e)
            } else {
                transcribe_models::recognition_error_message(&e)
            }
        })
    }
}
impl From<&AppSettings> for Preferences {
    fn from(s: &AppSettings) -> Self {
        let (route, mode, region, volc, has_key) = Route::resolve(s);
        // Check alternate routes against the same required fields as recognition.
        // Keep credentials out of the settings snapshot and filesystem checks out of render.
        let mut config = AsrConfig::from(s);
        let active_model = if route == Route::Local {
            voicex_core::local_asr::model_label().to_owned()
        } else {
            model_name::ModelName::asr_model_from_config(&config).unwrap_or_default()
        };
        let configured = Service::all()
            .filter(|service| {
                let id = match service {
                    Service::Volcengine => "volcengine",
                    Service::Qwen if has_key => "qwen",
                    Service::Provider(Engine::Coli) => return true, // picker runs its own detection
                    Service::Provider(Engine::DeepSeek)
                        if crate::polish::validate_deepseek_speech(s).is_err() =>
                    {
                        return false;
                    }
                    Service::Provider(engine) => engine.id(),
                    _ => return false,
                };
                config.provider_type = AsrProviderType::for_service(id, s);
                config.is_valid()
            })
            .collect();
        Self {
            configured,
            profiles: Engine::ALL.iter().map(|e| Profile::read(*e, s)).collect(),
            config_error: route.validate(s).err(),
            local_model: match route {
                Route::Local | Route::Provider(Engine::Transcribe, _) => {
                    Some(s.transcribe_local_model.clone())
                }
                Route::Provider(Engine::TinyAsr, _) => Some(s.tinyasr_language.clone()),
                Route::Provider(Engine::QwenLocal, _) => Some(s.qwen_local_model.clone()),
                _ => None,
            },
            active_model,
            options: s.into(),
            has_words: !s.dictionary_text.trim().is_empty(),
            mode,
            batch_model: s.qwen_asr_batch_model.clone(),
            workspace: s.qwen_asr_workspace_id.clone(),
            route,
            volc,
            #[cfg(test)]
            has_key,
            region,
            language: s.qwen_asr_language.clone(),
        }
    }
}

#[cfg(test)]
impl Preferences {
    pub fn streaming(&self) -> bool {
        self.route.streaming()
    }
}
#[derive(Clone, Default)]
pub struct Qwen {
    pub options: Options,
    pub mode: Mode,
    pub batch_model: String,
    pub workspace: String,
    pub region: Region,
    pub language: String,
    pub key: String,
}
pub(crate) fn custom_endpoint(raw: &str) -> bool {
    reqwest::Url::parse(raw).is_ok_and(|u| {
        u.scheme() == "wss"
            && u.host().is_some()
            && u.path() != "/"
            && u.username().is_empty()
            && u.password().is_none()
            && u.query().is_none()
            && u.fragment().is_none()
    })
}
impl Qwen {
    pub fn audio_realtime(&self) -> bool {
        self.mode != Mode::Batch && inference(&self.options.model)
    }
    pub fn audio_batch(&self) -> bool {
        self.mode != Mode::Realtime && needs_workspace(&self.batch_model)
    }
    pub fn supports_pickup_scene(&self) -> bool {
        (self.audio_realtime() && models::qwen_supports_pickup_scene(&self.options.model))
            || (self.audio_batch() && models::qwen_supports_pickup_scene(&self.batch_model))
    }
    pub fn supports_vocabulary_id(&self) -> bool {
        (self.audio_realtime() && models::qwen_precompiled_vocabulary(&self.options.model))
            || (self.audio_batch() && models::qwen_precompiled_vocabulary(&self.batch_model))
    }
    pub fn needs_space(&self) -> bool {
        self.audio_realtime() || self.audio_batch()
    }
    fn endpoint(&self) -> String {
        self.region
            .model_endpoint(&self.options.model, &self.options.endpoint)
    }
    pub fn validate_endpoints(&self) -> Result<(), String> {
        let base = self.endpoint();
        if self.region == Region::Custom && !custom_endpoint(&base) {
            return Err(tr("千问服务配置无效，请重新选择服务地域。").into());
        }
        let workspace = self.workspace.trim();
        let invalid =
            |_: AsrError| tr("请填写百炼业务空间 ID，只能包含英文、数字和连字符。").to_owned();
        if self.mode != Mode::Batch {
            if models::validate_model("qwen", &self.options.model, "realtime").is_err() {
                return Err(tr("请选择千问实时识别模型").into());
            }
            if self.audio_realtime() {
                funasr_client::qwen_inference_ws_url(&base, workspace).map_err(invalid)?;
            }
        }
        if self.mode != Mode::Realtime {
            if models::validate_model("qwen", &self.batch_model, "batch").is_err() {
                return Err(tr("请选择千问批处理模型").into());
            }
            qwen_batch::qwen_batch_endpoint(&base, self.audio_batch().then_some(workspace))
                .map_err(invalid)?;
        }
        Ok(())
    }
}
/// Both adapters have their own parameter sets. Crossing the protocol
/// boundary changes only the selected model and this ASR binding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BailianChoice {
    Mode(Mode),
    Qwen(String),
    Batch(String),
    Fun(String),
}
pub fn select_bailian(
    s: &mut AppSettings,
    id: &str,
    choice: Option<&BailianChoice>,
) -> Result<(), String> {
    use voicex_core::settings::services::BAILIAN;
    if !s
        .services
        .get(id)
        .is_some_and(|a| a.slot == BAILIAN && a.complete())
    {
        return Err(tr("所选服务不可用").into());
    }
    if let Some(BailianChoice::Fun(model)) = choice {
        s.bind("asr:funasr", id)?;
        models::validate_model("funasr", model, "realtime")
            .map_err(|_| tr("请选择千问实时识别模型"))?;
        s.funasr_model = model.clone();
        s.asr_provider_type = "funasr".into();
        return Preferences::from(&*s).config_error.map_or(Ok(()), Err);
    }
    s.bind("asr:qwen", id)?;
    let p = Preferences::from(&*s);
    let mut q = Qwen {
        key: String::new(),
        options: p.options,
        mode: p.mode,
        region: p.region,
        workspace: p.workspace,
        batch_model: p.batch_model,
        language: p.language,
    };
    match choice {
        Some(BailianChoice::Mode(mode)) => q.mode = *mode,
        Some(BailianChoice::Batch(model)) => q.batch_model = model.clone(),
        Some(BailianChoice::Qwen(model)) => {
            if s.asr_provider_type == "funasr" {
                q.mode = Mode::Realtime
            }
            q.options.model = model.clone();
        }
        Some(BailianChoice::Fun(_)) => unreachable!(),
        None => (),
    }
    // New official Key-only connections can use the older direct endpoint.
    // Do not rewrite inactive models, or silently substitute a user-selected ID.
    if q.workspace.is_empty() && matches!(choice, None | Some(BailianChoice::Mode(_))) {
        if q.audio_realtime() {
            q.options.model = realtime_models()
                .find(|id| !inference(id))
                .ok_or(tr("需业务空间 ID"))?
                .into();
        }
        if q.audio_batch() {
            q.batch_model = batch_models()
                .find(|id| !needs_workspace(id))
                .ok_or(tr("需业务空间 ID"))?
                .into();
        }
    }
    select(s, Some(q))
}

pub fn select(s: &mut AppSettings, change: Option<Qwen>) -> Result<(), String> {
    let Some(change) = change else {
        s.asr_provider_type = "transcribe-local".into();
        return Ok(());
    };
    change.validate_endpoints()?;
    let endpoint = change.endpoint();
    if change.audio_realtime() && !(200..=6000).contains(&change.options.silence) {
        return Err(tr("断句静音时长需在 200 到 6000 毫秒之间").into());
    }
    let same_origin = if change.region == Region::Custom {
        s.qwen_asr_ws_url == endpoint
    } else {
        Region::from_url(&s.qwen_asr_ws_url) == change.region
    };
    let key = change.key.trim();
    if key.is_empty() {
        if !same_origin || s.qwen_asr_api_key.trim().is_empty() {
            return Err(tr_format!(
                "请填写百炼{}的 ASR API Key",
                "Enter the ASR API key for Model Studio {}",
                change.region.title()
            ));
        }
    } else {
        if !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(tr("识别 Key 中含有空格或非英文字符").into());
        }
        s.qwen_asr_api_key = key.into();
    }
    s.asr_provider_type = "qwen".into();
    s.qwen_asr_recognition_mode = if change.mode == Mode::Batch {
        "batch"
    } else {
        "realtime"
    }
    .into();
    s.qwen_asr_post_recording_refine = change.mode == Mode::Refine;
    if !change.batch_model.is_empty() {
        s.qwen_asr_batch_model = change.batch_model;
    }
    s.qwen_asr_workspace_id = change.workspace.trim().into();
    s.qwen_asr_ws_url = endpoint;
    s.qwen_asr_language = change.language.trim().into();
    let o = change.options;
    s.qwen_asr_model = o.model;
    s.qwen_asr_native_polish = o.native_polish;
    s.qwen_asr_pickup_scene = o.pickup_scene;
    s.enable_asr_context = o.context;
    s.asr_dictionary_enabled.insert("qwen".into(), o.dictionary);
    s.qwen_asr_vocabulary_id = o.vocabulary.trim().into();
    s.qwen_asr_hotword_weight = o.weight;
    s.qwen_asr_semantic_punctuation_enabled = o.punctuation;
    s.qwen_asr_heartbeat = o.heartbeat;
    s.qwen_asr_max_sentence_silence_ms = o.silence;
    Ok(())
}

/// The UI owns cancellation until the server has finished, including the
/// gap after microphone release. New sessions never reuse this token.
pub struct Live {
    _cancel: DropGuard,
    pub closed: Option<(i64, Option<batch::Recording>)>,
    pub done: Option<(String, String)>,
}

impl Live {
    // Either the microphone or the server can finish first. Neither alone
    // owns the final handoff to history / refinement.
    pub fn completed(&mut self) -> Option<(i64, Option<batch::Recording>, String, String)> {
        self.closed.as_ref()?;
        let (text, model) = self.done.take()?;
        let (ms, audio) = self.closed.take()?;
        Some((ms, audio, text, model))
    }
}

pub struct Start {
    route: Route,
    jobs: Sender<Job>,
    cancel: CancellationToken,
}

pub fn begin(jobs: Sender<Job>, route: Route) -> (Live, Start) {
    let cancel = CancellationToken::new();
    (
        Live {
            _cancel: cancel.clone().drop_guard(),
            closed: None,
            done: None,
        },
        Start {
            jobs,
            cancel,
            route,
        },
    )
}

const CHUNK_MS: usize = 100;
const LOCAL_BUFFER_SECONDS: usize = 30;

pub struct Feed {
    recording: Option<Audio>,
    tx: mpsc::Sender<Vec<u8>>,
    overflow: &'static str,
    chunker: chunker::AudioChunker,
    frames: i64,
    rate: u32,
}

impl Start {
    pub fn open(self, id: u64, rate: u32) -> anyhow::Result<Feed> {
        // A cold local stream loads the model before reading PCM.
        // Bound unconsumed audio only, independent of total recording length.
        let (seconds, overflow) = match self.route {
            Route::Provider(Engine::TinyAsr, _) => (
                LOCAL_BUFFER_SECONDS,
                "TinyASR 本地识别积压过多，已停止录音，请重试",
            ),
            Route::Provider(Engine::XAsr, _) => (
                LOCAL_BUFFER_SECONDS,
                "X-ASR 本地识别积压过多，已停止录音，请重试",
            ),
            Route::Provider(Engine::QwenMlx, _) => (
                LOCAL_BUFFER_SECONDS,
                "MLX 本地识别积压过多，已停止录音，请重试",
            ),
            _ => (5, "识别服务连接过慢，已停止录音，请重试"),
        };
        let (tx, rx) = mpsc::channel(seconds * 1000 / CHUNK_MS);
        let recording = self.route.refine().then(|| Audio::new(rate)).transpose()?;
        self.jobs.send(Job::Stream(Connection {
            route: self.route,
            id,
            rate,
            rx,
            cancel: self.cancel,
        }))?;
        Ok(Feed {
            recording,
            tx,
            overflow,
            rate,
            chunker: chunker::AudioChunker::mono_pcm16(rate, CHUNK_MS as u32),
            frames: 0,
        })
    }
}

impl Feed {
    pub fn disconnected(&self) -> bool {
        self.tx.is_closed()
    }

    fn send(&self, bytes: Vec<u8>) -> anyhow::Result<()> {
        match self.tx.try_send(bytes) {
            Ok(()) => Ok(()),
            Err(mpsc::error::TrySendError::Full(_)) => {
                anyhow::bail!("{}", tr(self.overflow))
            }
            // A server error is already on the way to the UI. Preserve its reason.
            Err(mpsc::error::TrySendError::Closed(_)) => Ok(()),
        }
    }
    pub fn append(&mut self, pcm: &[i16]) -> anyhow::Result<()> {
        if let Some(recording) = &mut self.recording {
            recording.append(pcm)?;
        }
        let bytes: Vec<_> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
        self.frames += pcm.len() as i64;
        for frame in self.chunker.append(&bytes) {
            self.send(frame)?;
        }
        Ok(())
    }
    pub fn finish(
        mut self,
        id: u64,
        bus: &Bus,
        opus: Option<crate::audio::archive::SealedOpus>,
    ) -> anyhow::Result<()> {
        if let Some(tail) = self.chunker.flush() {
            self.send(tail)?;
        }
        // Publish microphone release BEFORE dropping tx, which lets the
        // writer send session.finish and the reader publish StreamDone.
        let ms = self.frames * 1000 / i64::from(self.rate);
        let pending_ms = (self.tx.max_capacity() - self.tx.capacity()) * CHUNK_MS;
        let recording = self.recording.map(|audio| batch::Recording { audio, opus });
        bus.try_send(Event::StreamClosed(id, ms, recording, pending_ms))
            .map_err(|_| anyhow::anyhow!("{}", tr("会话已退出")))
    }
}

impl Route {
    pub fn final_wait_ms(self, pending_ms: usize, recorded_ms: i64) -> u64 {
        if !matches!(
            self,
            Route::Provider(Engine::TinyAsr | Engine::XAsr | Engine::QwenMlx, _)
        ) || pending_ms == 0
        {
            return 15_000;
        }
        // A full recording still queued at key-up may be waiting for cold
        // start. Allow one additional real-time pass over the remaining PCM.
        let base = if pending_ms >= recorded_ms as usize {
            LOCAL_BUFFER_SECONDS * 1000
        } else {
            15_000
        };
        (base + pending_ms) as u64
    }
}

pub struct Connection {
    route: Route,
    id: u64,
    rate: u32,
    rx: mpsc::Receiver<Vec<u8>>,
    cancel: CancellationToken,
}

pub(crate) use file_stream::PROBE_AUDIO;
mod sample;
pub use sample::Sample;

impl Connection {
    pub fn start(
        self,
        bus: Bus,
        settings: Option<&AppSettings>,
        db: Option<&voicex_core::storage::Database>,
    ) {
        let Some(s) = settings.filter(|s| {
            let (route, _, _, _, has_key) = Route::resolve(s);
            route.streaming()
                && self.route == route
                && (route.service() != Service::Qwen || has_key)
        }) else {
            let _ = bus.try_send(Event::Failed(
                self.id,
                tr("请检查实时识别配置和凭证").into(),
            ));
            return;
        };
        if let Err(message) = self.route.validate(s) {
            let _ = bus.try_send(Event::Failed(self.id, message));
            return;
        }
        let config = Realtime::new(s, db);
        runtime::spawn(
            crate::connection_check::AsrCall::new(s, Some(&bus)).run(self.run(bus.clone(), config)),
        );
    }

    async fn run(self, bus: Bus, config: Realtime) {
        let Self {
            id,
            rate,
            rx,
            route,
            cancel,
        } = self;
        if cancel.is_cancelled() {
            return;
        }
        let mut first = true;
        let last = std::sync::Arc::new(file_stream::FileTranscript::default());
        let final_text = last.clone();
        let output = bus.clone();
        let model = config.history_model();
        let provider = config.provider();
        let result = config
            .stream(rate, rx, cancel.clone(), move |event| {
                if first {
                    trace::mark(id, "first_transcript");
                    first = false;
                }
                if event.is_final || event.definite {
                    final_text.record(event.clone());
                }
                let _ = output.try_send(Event::Transcript(id, event));
            })
            .await;
        if cancel.is_cancelled() {
            return;
        }
        let final_text = last.finish(&cancel, Ok(())).ok();
        let event = match (result, final_text) {
            (Ok(()), Some(text)) if !text.trim().is_empty() => Event::StreamDone(id, text, model),
            (Ok(()), _) if route.refine() => Event::StreamDone(id, String::new(), model),
            (Ok(()), _) => Event::Failed(id, tr("没有检测到语音，请重试").into()),
            (Err(err), _) => {
                let failure = AsrFailure::from_error(provider, &err);
                trace::mark(
                    id,
                    format!("stream_failure {:?} {:?}", failure.phase, failure.kind),
                );
                Event::Failed(id, failure_text(failure))
            }
        };
        let _ = bus.try_send(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_stop_budget_includes_cold_start_and_only_the_unconsumed_audio() {
        let local = Route::Provider(Engine::XAsr, AsrPipelineMode::Realtime);
        assert_eq!(local.final_wait_ms(0, 120_000), 15_000);
        assert_eq!(local.final_wait_ms(2000, 2000), 32_000);
        assert_eq!(local.final_wait_ms(2000, 120_000), 17_000);
        assert_eq!(
            Route::Qwen(Mode::Realtime).final_wait_ms(2000, 2000),
            15_000
        );
    }

    #[test]
    fn cold_local_asr_buffers_more_than_cloud_and_reports_a_full_queue_on_key_up() {
        for (route, seconds) in [
            (
                Route::Provider(Engine::TinyAsr, AsrPipelineMode::Realtime),
                30,
            ),
            (Route::Provider(Engine::XAsr, AsrPipelineMode::Realtime), 30),
            (
                Route::Provider(Engine::QwenMlx, AsrPipelineMode::Realtime),
                30,
            ),
            (Route::Qwen(Mode::Realtime), 5),
        ] {
            let (jobs, pending) = crossbeam_channel::unbounded();
            let (_live, start) = begin(jobs, route);
            let mut feed = start.open(1, 16000).unwrap();
            let Job::Stream(mut connection) = pending.recv().unwrap() else {
                panic!()
            };
            feed.append(&vec![0; seconds * 16000]).unwrap();
            // Once recognition starts, consumed frames free capacity for new audio.
            assert_eq!(connection.rx.try_recv().unwrap().len(), 3200);
            feed.append(&[1; 1601]).unwrap();
            let (bus, _events) = async_channel::unbounded();
            let error = feed.finish(1, &bus, None).unwrap_err().to_string();
            assert_eq!(
                error.contains("X-ASR") || error.contains("TinyASR") || error.contains("MLX"),
                seconds == 30
            );
        }
    }

    #[test]
    fn custom_qwen_ids_follow_shared_validation_and_timeouts_use_the_ui_language() {
        let mut q = Qwen::default();
        q.options.model = "custom-realtime-snapshot".into();
        q.batch_model = "custom-batch-snapshot".into();
        q.mode = Mode::Refine;
        q.validate_endpoints().unwrap();
        assert_eq!(
            display_error(AsrProviderType::Qwen, "ASR request timed out after 90s"),
            tr("请求超时，请重试")
        );
    }

    #[test]
    fn batch_models_are_scoped_to_their_workspace_and_realtime_is_opt_in() {
        let mut s = AppSettings::default();
        let mut change = Qwen {
            mode: Mode::Batch,
            key: "fixture".into(),
            batch_model: s.qwen_asr_batch_model.clone(),
            ..Default::default()
        };
        assert_eq!(change.batch_model, "qwen-audio-3.1-asr-flash");
        assert!(select(&mut s, Some(change.clone())).is_err());
        change.workspace = "test-space".into();
        select(&mut s, Some(change.clone())).unwrap();
        let prefs = Preferences::from(&s);
        assert!(prefs.route != Route::Local && !prefs.streaming());
        assert!(!s.qwen_asr_post_recording_refine);
        change.mode = Mode::Refine;
        change.batch_model = MODEL.into();
        assert!(select(&mut s, Some(change.clone())).is_err());
        change.batch_model = s.qwen_asr_batch_model.clone();
        for bad in ["", "not/a/host"] {
            change.workspace = bad.into();
            assert!(select(&mut s, Some(change.clone())).is_err());
            assert_eq!(Preferences::from(&s).mode, Mode::Batch);
        }
        change.workspace = " test-space ".into();
        change.key.clear();
        select(&mut s, Some(change)).unwrap();
        let prefs = Preferences::from(&s);
        assert!(prefs.streaming() && prefs.mode == Mode::Refine);
        assert!(
            batch::config(&s)
                .endpoint()
                .unwrap()
                .starts_with("https://test-space.cn-beijing.maas.aliyuncs.com/")
        );
        assert_eq!(s.qwen_asr_api_key, "fixture");
    }
    #[test]
    fn qwen4_supports_realtime_batch_and_mixed_refinement() {
        let rt = "qwen-audio-4-asr-streaming";
        let batch = "qwen-audio-4-asr";
        assert!(realtime_models().any(|id| id == rt));
        assert!(batch_models().any(|id| id == batch));
        let mut s = AppSettings::default();
        let mut q = Qwen {
            key: "fixture".into(),
            workspace: "fixture-space".into(),
            options: Options {
                model: rt.into(),
                vocabulary: "previous-list".into(),
                pickup_scene: models::QwenPickupScene::Far,
                ..Default::default()
            },
            batch_model: batch.into(),
            ..Default::default()
        };
        for mode in [Mode::Realtime, Mode::Batch, Mode::Refine] {
            q.mode = mode;
            assert!(q.supports_pickup_scene());
            assert!(!q.supports_vocabulary_id());
            select(&mut s, Some(q.clone())).unwrap();
            let prefs = Preferences::from(&s);
            assert_eq!(prefs.route, Route::Qwen(mode));
            assert_eq!(prefs.options.pickup_scene, models::QwenPickupScene::Far);
            assert_eq!(s.qwen_asr_vocabulary_id, "previous-list");
        }
        let Realtime::Inference(client, _) = Realtime::new(&s, None) else {
            panic!("expected Qwen streaming");
        };
        assert_eq!(
            client.config().qwen_pickup_scene,
            models::QwenPickupScene::Far
        );
        assert_eq!(
            batch::config(&s).qwen_pickup_scene,
            models::QwenPickupScene::Far
        );
        q.batch_model = rt.into();
        assert!(q.validate_endpoints().is_err());
        q.batch_model = "qwen-audio-3.1-asr-flash".into();
        assert!(q.supports_vocabulary_id());
        select(&mut s, Some(q)).unwrap();
        assert_eq!(s.qwen_asr_model, rt);
        assert!(s.qwen_asr_post_recording_refine);
    }

    #[test]
    fn switching_realtime_protocol_preserves_the_regional_key_and_applies_options() {
        let mut s = AppSettings {
            dictionary_text: "甲\n甲\n乙".into(),
            ..Default::default()
        };
        let mut q = Qwen {
            options: Options {
                model: MODEL.into(),
                ..Default::default()
            },
            key: "fixture".into(),
            ..Default::default()
        };
        select(&mut s, Some(q.clone())).unwrap();
        q.key.clear();
        q.options.model = "qwen-audio-3.1-asr-flash-message".into();
        assert!(select(&mut s, Some(q.clone())).is_err());
        q.workspace = "fixture-space".into();
        q.options.silence = 199;
        assert!(select(&mut s, Some(q.clone())).is_err());
        q.options.silence = 900;
        q.options.native_polish = true;
        q.options.vocabulary = "vocab-test".into();
        q.options.dictionary = false;
        for model in realtime_models() {
            q.options.model = model.into();
            select(&mut s, Some(q.clone())).unwrap();
            let prefs = Preferences::from(&s);
            assert!(prefs.streaming() && prefs.has_key);
            assert_eq!(prefs.options.model, model);
            assert_eq!(s.qwen_asr_api_key, "fixture");
            let stream = Realtime::new(&s, None);
            assert_eq!(stream.history_model(), format!("Qwen / {model}"));
            match stream {
                Realtime::Inference(mut c, history) => {
                    assert!(
                        history.is_empty()
                            && c.config().hotwords.is_empty()
                            && c.config().qwen_vocabulary_id.is_empty()
                    );
                    assert_eq!(
                        c.fixture_endpoint().as_ref().unwrap().as_str(),
                        funasr_client::qwen_inference_ws_url(&q.endpoint(), &q.workspace).unwrap()
                    );
                    assert_eq!(c.config().qwen_max_sentence_silence_ms, 900);
                    assert!(c.config().qwen_native_polish);
                }
                Realtime::Volcengine(..) | Realtime::Shared(..) => panic!(),
                Realtime::Legacy(c) => assert!(c.hotwords.is_empty() && model == MODEL),
            }
        }
        q.options.dictionary = true;
        select(&mut s, Some(q)).unwrap();
        assert_eq!(AsrConfig::from(&s).hotwords, ["甲", "乙"]);
        assert_eq!(AsrConfig::from(&s).qwen_vocabulary_id, "vocab-test");
    }
    #[test]
    fn custom_endpoints_never_inherit_another_hosts_credential() {
        let mut s = AppSettings {
            qwen_asr_api_key: "saved".into(),
            ..Default::default()
        };
        let mut q = Qwen {
            options: Options {
                model: MODEL.into(),
                ..Default::default()
            },
            region: Region::Custom,
            ..Default::default()
        };
        for invalid in [
            "ws://example.invalid/b",
            "wss://u@example.invalid/b",
            "wss://example.invalid/b?token=no",
        ] {
            q.options.endpoint = invalid.into();
            assert!(q.validate_endpoints().is_err());
        }
        q.options.endpoint = "wss://example.invalid/stream".into();
        assert!(select(&mut s, Some(q.clone())).is_err());
        q.key = "other".into();
        select(&mut s, Some(q.clone())).unwrap();
        q.key.clear();
        select(&mut s, Some(q.clone())).unwrap();
        q.options.endpoint = "wss://another.invalid/stream".into();
        assert!(select(&mut s, Some(q)).is_err());
        assert_eq!(s.qwen_asr_ws_url, "wss://example.invalid/stream");
    }
    #[test]
    fn sending_audio_requires_explicit_selection_and_a_dedicated_key() {
        let beijing = |key: &str| {
            Some(Qwen {
                options: Options {
                    model: MODEL.into(),
                    ..Default::default()
                },
                region: Region::Beijing,
                language: String::new(),
                key: key.into(),
                ..Default::default()
            })
        };
        let mut s = AppSettings {
            llm_qwen_api_key: "llm-only".into(),
            ..Default::default()
        };
        assert!(Preferences::from(&s).route == Route::Local);
        assert!(select(&mut s, beijing("")).is_err());
        select(&mut s, beijing("asr-only")).unwrap();
        assert!(Preferences::from(&s).route != Route::Local);
        select(&mut s, None).unwrap();
        assert_eq!(
            Preferences::from(&s).route,
            Route::Provider(Engine::Transcribe, AsrPipelineMode::Batch)
        );
        select(&mut s, beijing("")).unwrap();
        assert_eq!(s.qwen_asr_api_key, "asr-only");
        assert_eq!(s.llm_qwen_api_key, "llm-only");
        let singapore = |key: &str| {
            Some(Qwen {
                options: Options {
                    model: MODEL.into(),
                    ..Default::default()
                },
                region: Region::Singapore,
                language: " en ".into(),
                key: key.into(),
                ..Default::default()
            })
        };
        assert!(select(&mut s, singapore("")).is_err());
        assert_eq!(s.qwen_asr_ws_url, Region::Beijing.url());
        select(&mut s, singapore("sg")).unwrap();
        select(&mut s, None).unwrap();
        select(&mut s, singapore("")).unwrap();
        let saved = Preferences::from(&s);
        assert_eq!(saved.region, Region::Singapore);
        assert_eq!(saved.language, "en");
        assert_eq!(s.qwen_asr_api_key, "sg");
        assert!(saved.route != Route::Local && saved.has_key);
        s.qwen_asr_ws_url = "wss://other.invalid".into();
        let invalid = Preferences::from(&s);
        assert!(matches!(invalid.route, Route::Qwen(_)) && invalid.config_error.is_some());
        let incomplete = Preferences::from(&AppSettings {
            asr_app_key: "partial".into(),
            ..Default::default()
        });
        assert!(
            matches!(incomplete.route, Route::Volcengine(_)) && incomplete.config_error.is_some()
        );
        assert!(select(&mut s, beijing("")).is_err());
    }
}

#[cfg(all(test, feature = "stream-integration"))]
mod loopback;

#[test]
fn final_result_and_microphone_release_can_arrive_in_either_order() {
    for early in [false, true] {
        let (mut live, _) = begin(
            crossbeam_channel::unbounded().0,
            Route::Qwen(Mode::Realtime),
        );
        let done = || Some(("hello".to_owned(), "asr".to_owned()));
        if early {
            live.done = done();
        } else {
            live.closed = Some((123, None));
        }
        assert!(live.completed().is_none());
        if early {
            live.closed = Some((123, None));
        } else {
            live.done = done();
        }
        let (ms, _, text, _) = live.completed().unwrap();
        assert_eq!((ms, text.as_str()), (123, "hello"));
        assert!(live.completed().is_none());
    }
}

#[cfg(test)]
mod bailian_tests {
    use super::*;
    #[test]
    fn key_only_account_has_a_usable_direct_model_then_can_add_workspace() {
        let mut s = AppSettings {
            llm_qwen_api_key: "llm-key".into(),
            ..Default::default()
        };
        s.import_services();
        let id = s.services.bindings["llm:qwen"].clone();
        select_bailian(&mut s, &id, None).unwrap();
        assert!(!inference(&s.qwen_asr_model));
        select_bailian(&mut s, &id, Some(&BailianChoice::Mode(Mode::Refine))).unwrap();
        assert!(!needs_workspace(&s.qwen_asr_batch_model));
        let mut edit = s.services.public().get(&id).unwrap().clone();
        edit.access.project = "my-space".into();
        s.save_account(edit).unwrap();
        select_bailian(
            &mut s,
            &id,
            Some(&BailianChoice::Qwen(
                "qwen-audio-3.1-asr-flash-message".into(),
            )),
        )
        .unwrap();
        s.import_services();
        assert_eq!(s.services.accounts.len(), 1);
        assert_eq!(s.qwen_asr_workspace_id, "my-space");
        assert_eq!(s.llm_qwen_api_key, "llm-key");
        assert_eq!(s.qwen_asr_api_key, "llm-key");
        assert!(s.aliyun_tts_api_key.is_empty());
    }
}
