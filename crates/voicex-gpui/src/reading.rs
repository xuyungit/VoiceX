//! The UI owns the HUD generation. Native selection and backend startup may
//! dispatch to the main thread, so neither can run on the event loop.
use crate::i18n::tr;
use crate::tts::language;
pub(crate) mod routing;
pub(crate) mod voices;
pub(crate) use crate::tts::reading::SPOKEN_LANGUAGES;
use crate::{
    Event, Lab,
    dictation::Job,
    hotkey::{Binding, bindings_overlap},
    hud::state::{HudMode, HudPresentation, HudSharedState, ReadingSource},
    input_host::MainThread,
    inputs::Shortcut,
    selection::SelectionTarget,
    tts::{
        self, SessionSlot, SpeechProgress, TtsBackend, TtsStatus,
        read_session::{ReadAction, ReadError, ReadPlan, read_action},
        reading::*,
        text_stage::{prepare_text, validate_read_settings},
    },
};
use gpui_kit::App;
use std::{
    sync::{Arc, Mutex, OnceLock},
    time::Instant,
};
use voicex_core::{
    dictation::{Source, Stage},
    llm,
    settings::AppSettings,
    storage::{HistoryRecord, TtsCounters},
};

pub(crate) fn seed_models(
    legacy: bool,
) -> impl Iterator<Item = (String, voicex_core::settings::SeedTtsModel)> {
    use voicex_core::settings::SeedTtsModel::*;
    [("Seed-TTS 3.0".into(), V3), ("Seed-TTS 2.0".into(), V2)]
        .into_iter()
        .filter(move |(_, model)| !legacy || *model == V2)
}

pub(crate) enum Started {
    Read(crate::tts::read_session::Started),
    Preview,
}
impl Started {
    fn counters(self) -> Option<TtsCounters> {
        match self {
            Self::Read(read) => Some(read.counters()),
            Self::Preview => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    #[cfg(target_os = "macos")]
    System,
    NeuTts,
    QwenMlx,
    Edge,
    Volcengine,
    Aliyun,
    AssemblyAi,
    Deepgram,
    OpenAi,
    Gemini,
    Mimo,
    DeepSeek,
    Azure,
}
impl Engine {
    pub fn from_settings(s: &AppSettings) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|e| e.id() == s.tts_provider_type)
    }
    pub const ALL: &[Self] = &[
        #[cfg(target_os = "macos")]
        Self::System,
        Self::NeuTts,
        Self::QwenMlx,
        Self::Volcengine,
        Self::Aliyun,
        Self::AssemblyAi,
        Self::Deepgram,
        Self::OpenAi,
        Self::Gemini,
        Self::Mimo,
        Self::DeepSeek,
        Self::Azure,
        Self::Edge,
    ];
    pub fn local_model(self) -> bool {
        matches!(self, Self::NeuTts | Self::QwenMlx)
    }
    // The saved voice/size may be absent while another complete one can be selected.
    pub fn has_voice(self, installed: impl Fn(&str) -> bool) -> bool {
        use tts::{neutts, qwen_mlx};
        match self {
            Self::NeuTts => neutts::packages()
                .iter()
                .filter(|p| !p.voices.is_empty())
                .any(|p| {
                    neutts::required_for_language(&p.id)
                        .into_iter()
                        .all(&installed)
                }),
            Self::QwenMlx => qwen_mlx::SIZES.iter().any(|size| {
                qwen_mlx::required(size).is_ok_and(|ids| ids.into_iter().all(&installed))
            }),
            _ => false,
        }
    }
    pub fn voice_installed(self, models: &[crate::asr::local::ModelStatus]) -> bool {
        self.has_voice(|id| models.iter().any(|m| m.id == id && m.installed))
    }
    pub fn local_inventory(
        self,
        refresh: bool,
    ) -> Result<Vec<crate::asr::local::ModelStatus>, String> {
        fn inventory<M: crate::asr::model_manager::LocalModel>(
            m: &crate::asr::model_manager::ModelManager<M>,
            refresh: bool,
        ) -> Result<Vec<crate::asr::local::ModelStatus>, String> {
            Ok(if refresh {
                m.status()?
            } else {
                m.cached_status()?
            }
            .models)
        }
        match self {
            Self::NeuTts => inventory(tts::neutts::models()?, refresh),
            Self::QwenMlx => inventory(tts::qwen_mlx::models()?, refresh),
            _ => unreachable!(),
        }
    }
    pub fn available(self) -> bool {
        self != Self::QwenMlx || tts::qwen_mlx::supported()
    }
    pub fn label(self) -> &'static str {
        match self {
            #[cfg(target_os = "macos")]
            Self::System => tr("系统语音"),
            Self::QwenMlx => tr("Qwen3-TTS（本地 MLX）"),
            Self::NeuTts => tr("NeuTTS Mini 1（本地）"),
            Self::Edge => tr("Edge 在线"),
            Self::Volcengine => tr("火山引擎"),
            Self::Aliyun => tr("阿里云百炼（通义千问 TTS）"),
            Self::AssemblyAi => "AssemblyAI TTS 1.1",
            Self::Deepgram => "Deepgram",
            Self::OpenAi => "OpenAI",
            Self::Gemini => "Google Gemini",
            Self::Mimo => tr("小米 MiMo"),
            Self::DeepSeek => tr("DeepSeek 语音合成"),
            Self::Azure => tr("微软 Azure Speech"),
        }
    }
    pub fn credential(self, s: &AppSettings) -> Option<&str> {
        match self {
            Self::Volcengine => Some(&s.volc_tts_api_key),
            Self::Aliyun => Some(&s.aliyun_tts_api_key),
            Self::AssemblyAi => Some(s.speech_key("tts:assemblyai")),
            Self::Deepgram => Some(s.speech_key("tts:deepgram")),
            Self::OpenAi => Some(s.speech_key("tts:openai")),
            Self::Gemini => Some(s.speech_key("tts:gemini")),
            Self::Mimo => Some(&s.mimo_tts_api_key),
            Self::DeepSeek => crate::polish::validate_deepseek_speech(s)
                .ok()
                .map(|_| s.speech_key("tts:deepseek")),
            Self::Azure => Some(&s.azure_tts_api_key),
            _ => None,
        }
    }
    pub fn id(self) -> &'static str {
        match self {
            #[cfg(target_os = "macos")]
            Self::System => "system",
            Self::QwenMlx => tts::qwen_mlx::PROVIDER,
            Self::NeuTts => tts::neutts::PROVIDER,
            Self::Edge => PROVIDER_EDGE,
            Self::Volcengine => tts::voice::PROVIDER_VOLCENGINE,
            Self::Aliyun => tts::voice::PROVIDER_ALIYUN,
            Self::AssemblyAi => tts::voice::PROVIDER_ASSEMBLYAI,
            Self::Deepgram => tts::voice::PROVIDER_DEEPGRAM,
            Self::OpenAi => tts::voice::PROVIDER_OPENAI,
            Self::Gemini => tts::voice::PROVIDER_GEMINI,
            Self::Mimo => tts::voice::PROVIDER_MIMO,
            Self::DeepSeek => tts::voice::PROVIDER_DEEPSEEK,
            Self::Azure => tts::voice::PROVIDER_AZURE,
        }
    }
    fn backend(self, s: &AppSettings, _default_voice: bool) -> Arc<dyn TtsBackend> {
        match self {
            #[cfg(target_os = "macos")]
            Self::System if _default_voice => Arc::new(tts::mac_say::MacSayBackend::new()),
            #[cfg(target_os = "macos")]
            Self::System => Arc::new(tts::mac_system::MacSystemBackend::new(MainThread)),
            Self::QwenMlx => Arc::new(tts::qwen_mlx::Backend::new(s)),
            Self::NeuTts => Arc::new(tts::neutts::Backend::new(
                tts::neutts::Selection::from_settings(s),
            )),
            _ => tts::voice::cloud_backend(self.id(), Some(s)).expect("registered cloud backend"),
        }
    }
}

#[derive(Clone)]
pub struct Prompts<T> {
    pub summary: T,
    pub translate: T,
    pub preprocess: T,
}

impl Prompts<String> {
    fn from_settings(s: &AppSettings) -> Self {
        Self {
            summary: s
                .tts_summary_prompt_template
                .clone()
                .unwrap_or_else(|| tts::summary::default_template(&s.ui_language).to_owned()),
            translate: s.tts_translate_prompt_template.clone(),
            preprocess: s.tts_preprocess_prompt_template.clone(),
        }
    }
}

#[derive(Clone)]
pub struct SpeedEdit {
    pub key: String,
    pub revision: u64,
    pub voice: String,
    pub speed: voicex_core::settings::VoiceSpeed,
}

impl SpeedEdit {
    pub fn validate(&self, settings: &AppSettings) -> Result<(), String> {
        if self.key != tts::voice::translate_voice_key(settings)
            || self.revision != settings.services.revision
            || self.voice.is_empty()
        {
            return Err(tr("朗读模型已切换，请重新编辑").into());
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct SpeechFields {
    pub setup: Option<Engine>,
    pub prompts: Prompts<String>,
    pub voice_key: String,
    pub key: String,
    pub instruction: Option<String>,
    pub region: Option<String>,
    pub custom: [Option<String>; 2],
}

pub(crate) fn prompt_error(value: &str, summary: bool) -> Option<&'static str> {
    if value.trim().is_empty() {
        Some(tr("提示词不能为空，请填写或恢复默认。"))
    } else if summary && value.matches(tts::summary::DETAIL).count() > 1 {
        Some(tr("详略变量只能插入一次。"))
    } else {
        None
    }
}

impl SpeechFields {
    pub fn apply(self, s: &mut AppSettings) -> Result<(), String> {
        if tts::voice::translate_voice_key(s) != self.voice_key {
            return Err(tr("朗读模型已切换，请重新编辑").into());
        }
        if let Some(engine) = self.setup {
            // A first credential and its destination must land in the same write.
            let mut next = s.clone();
            next.tts_provider_type = engine.id().into();
            self.apply_fields(&mut next)?;
            if engine
                .credential(&next)
                .is_none_or(|key| key.trim().is_empty())
            {
                return Err(tr("请填写当前服务的 API Key").into());
            }
            *s = next;
            return Ok(());
        }
        self.apply_fields(s)
    }
    fn apply_fields(self, s: &mut AppSettings) -> Result<(), String> {
        for (text, summary) in [
            (&self.prompts.summary, true),
            (&self.prompts.translate, false),
            (&self.prompts.preprocess, false),
        ] {
            if let Some(message) = prompt_error(text, summary) {
                return Err(message.into());
            }
        }
        if Engine::from_settings(s) == Some(Engine::DeepSeek) && !self.key.trim().is_empty() {
            crate::polish::validate_deepseek_speech(s)?;
        }
        // Prompts are common to all engines, including ones without an API key.
        s.tts_summary_prompt_template = (self.prompts.summary
            != tts::summary::default_template(&s.ui_language))
        .then_some(self.prompts.summary);
        s.tts_translate_prompt_template = self.prompts.translate;
        s.tts_preprocess_prompt_template = self.prompts.preprocess;
        let key = match Engine::from_settings(s) {
            Some(Engine::Edge | Engine::NeuTts) => return Ok(()),
            Some(Engine::QwenMlx) => {
                if s.qwen_tts_style == tts::qwen_mlx::CUSTOM
                    && let Some(text) = self.instruction
                {
                    s.qwen_tts_instruction = text;
                }
                return Ok(());
            }
            #[cfg(target_os = "macos")]
            Some(Engine::System) => return Ok(()),
            Some(Engine::Volcengine) => {
                if let Some(text) = self.instruction {
                    s.volc_tts_instruction_v3 = text;
                }
                &mut s.volc_tts_api_key
            }
            Some(Engine::Aliyun) => {
                if let Some(text) = self.instruction {
                    s.aliyun_tts_instruction = text;
                }
                &mut s.aliyun_tts_api_key
            }
            Some(Engine::AssemblyAi) => &mut s.assemblyai_api_key,
            Some(Engine::Deepgram) => &mut s.deepgram_api_key,
            Some(Engine::OpenAi) => {
                if let Some(text) = self.instruction {
                    s.openai_tts_instruction = text;
                }
                // The selected service owns the credential, including its region.
                return Ok(());
            }
            Some(Engine::Gemini) => {
                if let Some(text) = self.instruction {
                    s.gemini_tts_instruction = text;
                }
                &mut s.gemini_api_key
            }
            Some(Engine::Mimo) => {
                if let Some(text) = self.instruction {
                    s.mimo_tts_instruction = text;
                }
                &mut s.mimo_tts_api_key
            }
            Some(Engine::Azure) => {
                if let Some(region) = self.region {
                    tts::azure::checked_region(&region)
                        .map_err(|_| tr("请输入有效的 Azure 区域，例如 eastus"))?;
                    s.azure_tts_region = region.trim().to_owned();
                }
                &mut s.azure_tts_api_key
            }
            Some(Engine::DeepSeek) => &mut s.llm_deepseek_api_key,
            None if self.key.trim().is_empty() => return Ok(()),
            _ => return Err(tr("请先选择朗读引擎").into()),
        };
        if !self.key.trim().is_empty() {
            self.key.trim().clone_into(key);
        }
        let [ordinary, translated] = self.custom;
        if let Some(ordinary) = ordinary {
            *tts::voice::provider_voice_slot(s) = ordinary;
        }
        if let Some(translated) = translated {
            crate::inputs::Edit::TranslateVoice(translated).apply(s)?;
        }
        Ok(())
    }
}

pub fn kind_label(kind: ReadKind) -> &'static str {
    match kind {
        ReadKind::Read => tr("普通朗读"),
        ReadKind::Translate => tr("翻译朗读"),
        ReadKind::Summary => tr("概要朗读"),
    }
}

#[derive(Clone)]
pub struct Preferences {
    pub modes: crate::tray_menu::ReadingModes,
    pub binding: Option<Binding>,
    translate: Option<Binding>,
    pub summary_unassigned: bool,
    summary: Option<Binding>,
    pub engine: Option<Engine>,
    pub qwen: tts::qwen_mlx::Selection,
    pub neutts: tts::neutts::Selection,
    pub catalog_scope: Option<tts::catalog::Scope>,
    pub voice_key: String,
    pub seed: voicex_core::settings::SeedTtsModel,
    pub seed_legacy: bool,
    pub deepgram: voicex_core::settings::DeepgramTtsModel,
    pub aliyun: String,
    pub assemblyai_language: String,
    pub openai: String,
    pub gemini: String,
    pub pitch: i32,
    pub instruction: Option<String>,
    credentials: Vec<(Engine, bool)>,
    pub region: String,
    pub plan: ReadPlan,
    pub saved_rates: Option<voicex_core::settings::services::SavedRates>,
    pub preprocess: bool,
    pub source: String,
    pub target: String,

    pub summary_language: voicex_core::settings::SummaryLanguage,
    pub detail: tts::Detail,
    pub limits: [usize; 3],
    pub prompts: Prompts<String>,
    pub save_translation: bool,
    pub copy_translation: bool,
    pub system_volume: f32,
    pub policy: routing::Policy,
    pub voice_override: Option<String>,
}
impl Preferences {
    pub fn key_saved(&self, engine: Engine) -> Option<bool> {
        self.credentials
            .iter()
            .find(|(e, _)| *e == engine)
            .map(|(_, saved)| *saved)
    }
    pub fn configured(&self, engine: Engine) -> bool {
        match engine {
            Engine::Edge => true,
            Engine::QwenMlx => self.qwen.check().is_ok(),
            Engine::NeuTts => tts::neutts::models().is_ok_and(|m| self.neutts.check(m).is_ok()),
            #[cfg(target_os = "macos")]
            Engine::System => true,
            Engine::Azure
                if self.region.trim().is_empty()
                    || tts::azure::checked_region(&self.region).is_err() =>
            {
                false
            }
            _ => self.key_saved(engine) == Some(true),
        }
    }
    // Presets never need credentials. System voice enumeration must use
    // AVSpeech even when the default voice will speak via say.
    pub fn catalog(&self, engine: Engine) -> Arc<dyn TtsBackend> {
        engine.backend(
            &AppSettings {
                volc_tts_model: self.seed,
                deepgram_tts_model: self.deepgram,
                aliyun_tts_model: self.aliyun.clone(),
                ..AppSettings::default()
            },
            false,
        )
    }
    pub fn from_settings(s: &AppSettings) -> Result<Self, String> {
        use crate::inputs::stored_binding;
        let summary = stored_binding(&s.tts_summary_hotkey_config, None);
        let engine = Engine::from_settings(s);
        let voice_key = tts::voice::translate_voice_key(s);
        Ok(Self {
            modes: s.into(),
            saved_rates: s.saved_rates(&s.tts_provider_type),
            binding: stored_binding(
                &s.tts_hotkey_config,
                Shortcut::Reading(ReadKind::Read).default_binding(),
            ),
            translate: stored_binding(
                &s.tts_translate_hotkey_config,
                Shortcut::Reading(ReadKind::Translate).default_binding(),
            ),
            summary_unassigned: s.tts_summary_hotkey_config.is_none(),
            summary,
            engine,
            qwen: tts::qwen_mlx::Selection::from_settings(s),
            neutts: tts::neutts::Selection::from_settings(s),
            catalog_scope: tts::catalog::Query::from_settings(s).map(|q| q.scope()),
            region: s.azure_tts_region.clone(),
            seed: s.volc_tts_model,
            deepgram: s.deepgram_tts_model,
            seed_legacy: s.services.volc_tts_legacy().is_some(),
            aliyun: s.aliyun_tts_model.clone(),
            assemblyai_language: s.assemblyai_tts_language.clone(),
            openai: s.openai_tts_model.clone(),
            gemini: s.gemini_tts_model.clone(),
            pitch: s.volc_tts_pitch_v3,
            instruction: match engine {
                // Changing a style does not rebuild the provider form.
                Some(Engine::QwenMlx) => Some(s.qwen_tts_instruction.clone()),
                Some(Engine::OpenAi) => Some(s.openai_tts_instruction.clone()),
                Some(Engine::Gemini) => Some(s.gemini_tts_instruction.clone()),
                Some(Engine::Mimo) => Some(s.mimo_tts_instruction.clone()),
                Some(Engine::Volcengine)
                    if s.volc_tts_model == voicex_core::settings::SeedTtsModel::V3 =>
                {
                    Some(s.volc_tts_instruction_v3.clone())
                }
                Some(Engine::Aliyun) if tts::aliyun::supports_instruction(&s.aliyun_tts_model) => {
                    Some(s.aliyun_tts_instruction.clone())
                }
                _ => None,
            },
            credentials: Engine::ALL
                .iter()
                .filter_map(|&e| e.credential(s).map(|key| (e, !key.trim().is_empty())))
                .collect(),
            plan: ReadPlan::new(
                ReadKind::Read,
                Some(s),
                tts::voice::voice_request(s, String::new()),
            ),
            preprocess: s.tts_preprocess_enabled,
            source: s.tts_translate_source_language.clone(),
            target: s.tts_translate_target_language.clone(),
            summary_language: s.tts_summary_language.clone(),
            detail: s.tts_summary_detail,
            limits: ReadKind::ALL.map(|kind| kind.limit(s)),
            prompts: Prompts::from_settings(s),
            save_translation: s.tts_translate_save_history,
            copy_translation: s.tts_translate_copy_to_clipboard,
            system_volume: s.system_tts_volume,
            policy: routing::Policy::new(s),
            voice_override: translation_voice(s, &voice_key).map(str::to_owned),
            voice_key,
        })
    }

    pub fn key(&self, kind: ReadKind) -> Option<&Binding> {
        match kind {
            ReadKind::Read => self.binding.as_ref(),
            ReadKind::Translate => self.translate.as_ref(),
            ReadKind::Summary => self.summary.as_ref(),
        }
    }

    fn accepts(
        &self,
        kind: ReadKind,
        target: SelectionTarget,
        dictation: Option<&Binding>,
    ) -> bool {
        self.modes.enabled(kind)
            && (target == SelectionTarget::BeforeTrayMenu
                || (self.key(kind).is_some() && !self.conflicts(kind, dictation)))
    }

    pub fn keys(&self, dictation: Option<&Binding>) -> Vec<(ReadKind, Binding)> {
        ReadKind::ALL
            .into_iter()
            .filter(|kind| {
                self.engine.is_some() && self.accepts(*kind, SelectionTarget::Foreground, dictation)
            })
            .filter_map(|kind| Some((kind, self.key(kind)?.clone())))
            .collect()
    }

    // A conflicting saved shortcut disables only the lower-priority action.
    pub fn conflicts(&self, kind: ReadKind, dictation: Option<&Binding>) -> bool {
        let Some(key) = self.key(kind).filter(|_| self.modes.enabled(kind)) else {
            return false;
        };
        dictation.is_some_and(|d| bindings_overlap(key, d))
            || ReadKind::ALL
                .into_iter()
                .take_while(|k| *k != kind)
                .filter(|k| self.modes.enabled(*k))
                .filter_map(|k| self.key(k))
                .any(|prior| bindings_overlap(key, prior))
    }
}

fn report_speech(bus: &crate::Bus, scope: Option<crate::connection_check::Scope>, reason: &str) {
    if let Some(scope) = scope
        && let Some(issue) = crate::connection_check::Issue::provider(
            reason,
            voicex_core::settings::services::Capability::Tts,
        )
    {
        issue.send(bus, scope);
    }
}

/// Resolve stable reading error codes to HUD messages.
fn error_message(kind: ReadKind, err: &ReadError) -> String {
    static MESSAGES: std::sync::LazyLock<serde_json::Value> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!("../../../assets/config/reading/errors.json"))
            .expect("bundled reading messages")
    });
    let messages = &MESSAGES[crate::i18n::locale()];
    if kind == ReadKind::Summary {
        if let ReadError::Stage(LlmStageError::TooLong { chars, limit }) = err {
            return messages["summaryLimit"]
                .as_str()
                .unwrap()
                .replace("{chars}", &chars.to_string())
                .replace("{limit}", &limit.to_string());
        }
        if matches!(err.code(), "backend" | "start_timeout") {
            return messages["summaryVoiceFailed"].as_str().unwrap().to_owned();
        }
    }
    let code = err.code();
    let key = MESSAGES["codes"][code].as_str().unwrap_or(code);
    messages[key].as_str().unwrap_or(code).to_owned()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct RepeatMenu {
    pub cloud: bool,
    pub languages: [bool; SPOKEN_LANGUAGES.len()],
}

impl RepeatMenu {
    fn supports(&self, code: &str) -> bool {
        SPOKEN_LANGUAGES
            .iter()
            .zip(self.languages)
            .any(|(&lang, enabled)| enabled && lang == code)
    }
}

// Kept only for the active reading. A retry never selects new text or calls an LLM.
struct Script {
    menu: RepeatMenu,
    text: String,
    source: ReadingSource,
    key: String,
    connection: Option<crate::connection_check::Scope>,
}

#[derive(Clone)]
struct Progress {
    script: Arc<Mutex<Option<Script>>>,
    kind: ReadKind,
    phase: Arc<Mutex<ReadingPhase>>,
    source: Arc<OnceLock<ReadingSource>>,
}

impl Progress {
    fn new(kind: ReadKind) -> Self {
        Self {
            kind,
            script: Default::default(),
            phase: Arc::new(Mutex::new(ReadingPhase::Preparing)),
            source: Default::default(),
        }
    }

    fn update(&self, hud: &mut HudSharedState) {
        hud.reading_kind = self.kind;
        if let Some(source) = self.source.get() {
            hud.reading_source = *source;
        }
        let phase = *self.phase.lock().unwrap();
        hud.mode = match phase {
            ReadingPhase::Preparing | ReadingPhase::Short => HudMode::ReadingPrepare,
            ReadingPhase::Speaking => HudMode::ReadingSpeak,
            _ => HudMode::ReadingTranslate,
        };
        if self.kind == ReadKind::Summary {
            phase.as_str().clone_into(&mut hud.summary_phase);
            hud.summary_progress = match phase {
                ReadingPhase::Extracting(index, total) => format!(" {index}/{total}"),
                _ => String::new(),
            };
        }
    }
}

// The DB worker supplies a snapshot, never a live connection or a key to the UI.
pub struct Request {
    preview: Option<SpeedEdit>,
    // Voice previews never read a selection.
    repeat: Option<Script>,
    language: Option<String>,
    target: Option<SelectionTarget>,
    id: u64,
    progress: Progress,
    token: tts::CancelToken,
    backend: Arc<OnceLock<Arc<dyn TtsBackend>>>,
    jobs: crossbeam_channel::Sender<Job>,
}

fn output_language(kind: ReadKind, s: &AppSettings) -> Option<String> {
    use voicex_core::settings::SummaryLanguage;
    match kind {
        ReadKind::Read => None,
        ReadKind::Translate => Some(s.tts_translate_target_language.clone()),
        ReadKind::Summary => match &s.tts_summary_language {
            SummaryLanguage::Source => None,
            SummaryLanguage::Ui => Some(voicex_core::ui_locale::resolve_ui_locale(&s.ui_language)),
            SummaryLanguage::Fixed(lang) => Some(lang.clone()),
        },
    }
}

fn plan_for(kind: ReadKind, settings: &mut AppSettings) -> ReadPlan {
    let engine = Engine::from_settings(settings);
    // Only this read's settings snapshot is passed to the backend.
    if engine == Some(Engine::QwenMlx) && kind != ReadKind::Read {
        settings.qwen_tts_language =
            output_language(kind, settings).unwrap_or_else(|| tts::qwen_mlx::AUTO.into());
    }
    if kind == ReadKind::Translate && engine != Some(Engine::NeuTts) {
        tts::voice::apply_translate_voice_override(settings);
    }
    ReadPlan::new(
        kind,
        Some(settings),
        tts::voice::voice_request(settings, String::new()),
    )
}

fn save_translation(
    s: &AppSettings,
    original: String,
    text: &str,
    jobs: &crossbeam_channel::Sender<Job>,
) {
    let task_settings = s
        .task_settings(voicex_core::settings::services::Task::ReadTranslate)
        .ok();
    let s = task_settings.as_deref().unwrap_or(s);
    let selected = llm::settings_for_llm_key(s, &s.tts_llm_provider_key);
    let name = llm::model_label(&selected, &llm::build_llm_config_from_settings(&selected));
    let row = HistoryRecord::translated_reading(original, text.into(), name);
    let _ = jobs.send(Job::Save(Box::new(row), None));
}

impl Request {
    fn stage(
        &self,
        settings: &AppSettings,
        bus: &crate::Bus,
        source: ReadingSource,
        text: String,
    ) -> Result<tts::read_session::StagedText, LlmStageError> {
        let _ = self.progress.source.set(source);
        crate::trace::mark(
            self.id,
            format_args!(
                "reading_input kind={} source={} chars={}",
                self.progress.kind.as_str(),
                source.as_str(),
                text.chars().count()
            ),
        );
        prepare_text(
            self.progress.kind,
            Some(settings),
            text,
            &self.token,
            &self.progress.phase,
            |s, source, translated| save_translation(s, source, translated, &self.jobs),
            |task, status| {
                crate::connection_check::llm_error(bus, settings, task, llm::Failure::Http(status))
            },
        )
    }

    pub fn start(
        mut self,
        bus: crate::Bus,
        settings: Option<AppSettings>,
        snapshot: voices::Snapshot,
    ) {
        let id = self.id;
        let Some(mut settings) = settings else {
            let _ = bus.try_send(Event::Failed(id, tr("无法读取朗读设置").into()));
            return;
        };
        // Recheck the worker's current settings for both preview and live playback.
        if Engine::from_settings(&settings) == Some(Engine::DeepSeek)
            && let Err(message) = crate::polish::validate_deepseek_speech(&settings)
        {
            let _ = bus.try_send(Event::Failed(id, message.into()));
            return;
        }
        std::thread::spawn(move || {
            let kind = self.progress.kind;
            let result = (|| {
                let engine = Engine::from_settings(&settings).ok_or_else(|| {
                    ReadError::Engine(tts::TtsError::Backend("unsupported provider".into()))
                })?;
                let mut policy = routing::Policy::new(&settings);
                if let Some(edit) = &self.preview {
                    if let Err(e) = edit.validate(&settings) {
                        let _ = bus.try_send(Event::Failed(id, e));
                        return Ok(None);
                    }
                    policy.base.clone_from(&edit.voice);
                    policy.automatic = false;
                }
                if self.language.is_some() && self.target.is_some() {
                    policy.automatic = true;
                }
                let explicit = self
                    .language
                    .clone()
                    .or_else(|| output_language(kind, &settings));
                let read_input = |target, settings: &AppSettings| {
                    let plan = ReadPlan::new(
                        kind,
                        Some(settings),
                        tts::voice::voice_request(settings, String::new()),
                    );
                    plan.select(MainThread, target, &self.token, |request| {
                        let result = crate::selection::read_selection(request);
                        let method = match &result {
                            Ok(outcome) => outcome.source.as_str(),
                            Err(err) => err.code(),
                        };
                        crate::trace::mark(
                            id,
                            format_args!("selection target={} result={method}", target.as_str()),
                        );
                        result
                    })
                };
                let mut input = None;
                let mut language = explicit;
                let repeating = self.repeat.is_some();
                if let Some(script) = self.repeat.take() {
                    if script.key != tts::voice::translate_voice_key(&settings)
                        || script.connection
                            != crate::connection_check::bound(
                                &settings,
                                &format!("tts:{}", engine.id()),
                            )
                    {
                        let _ = bus
                            .try_send(Event::Failed(id, tr("朗读模型已切换，请重新编辑").into()));
                        return Ok(None);
                    }
                    input = Some((script.source, script.text));
                } else if self.target.is_some() {
                    validate_read_settings(kind, Some(&settings)).map_err(ReadError::Stage)?;
                }
                if let Some(target) = self.target
                    && language.is_none()
                    && policy.needs_detection(kind)
                {
                    let selected = read_input(target, &settings)?;
                    language = language::detect(&selected.1).map(str::to_owned);
                    input = Some(selected);
                }
                let rows = || snapshot.get_or_init(|| routing::inventory(engine, &settings));
                if let Some(locale) = language.as_deref() {
                    let choice = policy.resolve(kind, locale, rows(), false);
                    if let Some(issue) = choice.issue
                        && issue != routing::Issue::Unknown
                    {
                        let _ = bus.try_send(Event::Failed(id, issue.message().into()));
                        return Ok(None);
                    }
                    choice
                        .id
                        .clone_into(tts::voice::provider_voice_slot(&mut settings));
                    if engine == Engine::AssemblyAi
                        && (kind != ReadKind::Read
                            || settings.assemblyai_tts_language.is_empty()
                            || self.language.is_some())
                        && let Some(v) = voicex_core::settings::ASSEMBLYAI_VOICES
                            .iter()
                            .find(|v| v.locale == speech_language(locale))
                    {
                        settings.assemblyai_tts_language.clone_from(&v.language);
                    }
                }
                if engine == Engine::NeuTts {
                    let choice = tts::neutts::Selection::from_settings(&settings);
                    let result = tts::neutts::models().and_then(|m| choice.check(m));
                    if let Err(e) = result {
                        let message = match e.as_str() {
                            "Unsupported NeuTTS target language" => {
                                tr("NeuTTS 不支持所选目标语言。")
                            }
                            "unsupported_platform" | "bundled_engine_missing" => {
                                tr("当前设备无法加载 NeuTTS 推理库。")
                            }
                            _ => tr("请先在「模型与服务」中下载所需的 NeuTTS 模型和语言包。"),
                        };
                        let _ = bus.try_send(Event::Failed(id, message.into()));
                        return Ok(None);
                    }
                    settings.neutts_voice = choice.main;
                }
                if engine == Engine::QwenMlx
                    && tts::qwen_mlx::Selection::from_settings(&settings)
                        .check()
                        .is_err()
                {
                    let message = if tts::qwen_mlx::supported() {
                        tr("请先在「模型与服务」中下载 Qwen3-TTS 引擎和所选模型。")
                    } else {
                        tr("MLX 需要 Apple Silicon 芯片和 macOS 15 或更高版本。")
                    };
                    let _ = bus.try_send(Event::Failed(id, message.into()));
                    return Ok(None);
                }
                if input.is_none()
                    && let Some(target) = self.target
                {
                    input = Some(read_input(target, &settings)?);
                }
                if self.token.is_cancelled() {
                    return Err(ReadError::Cancelled);
                }
                let mut plan = plan_for(kind, &mut settings);
                let voice = tts::voice::provider_voice(&settings);
                let speed = self
                    .preview
                    .as_ref()
                    .map(|edit| &edit.speed)
                    .or_else(|| policy.saved.speeds.get(voice));
                if let Some(speed) = speed {
                    // Fixed voices can have language-specific tempo without changing
                    // the backend's pronunciation hints or running detection twice.
                    let code = language.as_deref().map(speech_language).or_else(|| {
                        if speed.languages.is_empty() || policy.needs_detection(kind) {
                            return None;
                        }
                        language::detect(&input.as_ref()?.1)
                    });
                    if let Some(percent) = speed.resolve(code.unwrap_or_default()) {
                        plan.request.rate = Some(tts::voice::normalized_rate(percent));
                    }
                }
                if engine == Engine::QwenMlx
                    && let Some(language) = &self.language
                {
                    settings.qwen_tts_language.clone_from(language);
                }
                // Preserve native auto pronunciation on mixed source text.
                let spoken = self
                    .language
                    .clone()
                    .or_else(|| output_language(kind, &settings))
                    .or_else(|| language.clone().filter(|l| policy.seed_requires_code(l)));
                let backend = self.backend.get_or_init(|| {
                    if let Some(locale) = spoken
                        && matches!(engine, Engine::Volcengine | Engine::Aliyun)
                    {
                        return tts::voice::cloud_backend_for_language(
                            engine.id(),
                            Some(&settings),
                            Some(&locale),
                        )
                        .expect("registered TTS engine");
                    }
                    engine.backend(&settings, plan.request.voice.is_none())
                });
                if self.target.is_none() {
                    let mut request = plan.request;
                    request.text = match engine {
                        Engine::Deepgram => tts::deepgram::preview(&settings)
                            .map_err(|e| ReadError::Engine(tts::TtsError::Backend(e)))?
                            .into(),
                        Engine::NeuTts => tts::neutts::Selection::from_settings(&settings)
                            .preview()
                            .into(),
                        Engine::QwenMlx => tts::qwen_mlx::Selection::from_settings(&settings)
                            .preview()
                            .map_err(|e| ReadError::Engine(tts::TtsError::Backend(e)))?
                            .into(),
                        _ => {
                            let locale = language
                                .as_deref()
                                .or_else(|| {
                                    snapshot
                                        .get_or_init(|| routing::inventory(engine, &settings))
                                        .iter()
                                        .find(|v| v.id == policy.base)
                                        .map(|v| v.language.as_str())
                                })
                                .unwrap_or(&policy.ui);
                            let code = speech_language(locale);
                            tts::voice::preview_sample(if matches!(code, "mul" | "") {
                                speech_language(&policy.ui)
                            } else {
                                code
                            })
                            .into()
                        }
                    };
                    if self.token.is_cancelled() {
                        return Err(ReadError::Cancelled);
                    }
                    backend
                        .start(request, self.token.clone())
                        .map_err(ReadError::Engine)?;
                    return Ok(Some(Started::Preview));
                };
                let mut script = None;
                let started = plan.speak(
                    input.expect("live selection"),
                    &self.token,
                    backend.as_ref(),
                    |source, text| {
                        let prepared = if repeating {
                            tts::read_session::StagedText::plain(text)
                        } else {
                            self.stage(&settings, &bus, source, text)?
                        };
                        if output_language(kind, &settings).is_none() {
                            script = Some((source, prepared.text.clone()));
                        }
                        Ok(prepared)
                    },
                )?;
                // Resolve menu options only after the backend has started playback.
                if let Some((source, text)) = script {
                    let catalog = snapshot.get_or_init(|| routing::inventory(engine, &settings));
                    let menu = policy.repeat_menu(kind, catalog, &settings);
                    if menu.languages.contains(&true) {
                        *self.progress.script.lock().unwrap() = Some(Script {
                            menu,
                            text,
                            source,
                            key: tts::voice::translate_voice_key(&settings),
                            connection: crate::connection_check::bound(
                                &settings,
                                &format!("tts:{}", engine.id()),
                            ),
                        });
                    }
                }
                Ok(Some(Started::Read(started)))
            })();
            let event = match result {
                Ok(None) => return,
                Ok(Some(started)) => Event::ReadStarted(id, started),
                Err(err) => {
                    let code = err.code();
                    if code == "cancelled" {
                        return;
                    }
                    if let ReadError::Engine(tts::TtsError::Backend(reason)) = &err
                        && let Some(engine) = Engine::from_settings(&settings)
                    {
                        report_speech(
                            &bus,
                            crate::connection_check::bound(
                                &settings,
                                &format!("tts:{}", engine.id()),
                            ),
                            reason,
                        );
                    }
                    crate::trace::mark(id, format_args!("reading_error code={code}"));
                    Event::Failed(id, error_message(kind, &err))
                }
            };
            let _ = bus.try_send(event);
        });
    }
}

pub struct Reader {
    voice_scope: Option<crate::connection_check::Scope>,
    progress: Progress,
    backend: Arc<OnceLock<Arc<dyn TtsBackend>>>,
    slot: SessionSlot,
    started: Option<Started>,
    caption: Option<SpeechProgress>,
    captions: bool,
}

impl Reader {
    pub fn prepare(&self, hud: &mut HudSharedState) {
        self.progress.update(hud);
        hud.presentation = if self.captions {
            HudPresentation::Caption
        } else {
            HudPresentation::CompactRead
        };
    }

    fn update(&mut self, hud: &mut HudSharedState) -> bool {
        let previous = hud.mode;
        self.progress.update(hud);
        let Some(started) = &self.started else {
            return true;
        };
        let Some(backend) = self.backend.get() else {
            return true;
        };
        if let Started::Read(read) = started {
            hud.reading_source = read.source;
        }
        if backend.status() == TtsStatus::Speaking {
            hud.mode = HudMode::ReadingSpeak;
        }
        if self.captions {
            if let Some(next) = next_caption(self.caption.as_ref(), backend.progress()) {
                hud.caption_text.clone_from(&next.text);
                self.caption = Some(next);
                return true;
            }
            return previous != hud.mode || hud.mode != HudMode::ReadingSpeak;
        } else if let Some(level) = backend.audio_level() {
            hud.set_reading_level(level);
        }
        true
    }

    fn finish(self) -> Option<TtsCounters> {
        if self.slot.is_active() {
            self.slot.release();
            if let Some(backend) = self.backend.get()
                && let Err(e) = backend.stop()
            {
                log::warn!("Failed to stop speech: {e}");
            }
        }
        self.started.and_then(Started::counters)
    }
}

impl Lab {
    pub fn toggle_reading(
        &mut self,
        kind: ReadKind,
        target: SelectionTarget,
        cx: &mut App,
    ) -> anyhow::Result<()> {
        self.begin_reading(kind, Some(target), None, None, None, cx)
    }
    pub(crate) fn preview_voice(&mut self, cx: &mut App) -> anyhow::Result<()> {
        self.flush_settings(cx)?;
        self.begin_reading(ReadKind::Read, None, None, None, None, cx)
    }
    pub(crate) fn preview_language(
        &mut self,
        kind: ReadKind,
        language: String,
        cx: &mut App,
    ) -> anyhow::Result<()> {
        self.flush_settings(cx)?;
        self.begin_reading(kind, None, Some(language), None, None, cx)
    }
    pub(crate) fn preview_speed(
        &mut self,
        edit: SpeedEdit,
        language: String,
        cx: &mut App,
    ) -> anyhow::Result<()> {
        self.flush_settings(cx)?;
        self.begin_reading(ReadKind::Read, None, Some(language), None, Some(edit), cx)
    }
    pub(crate) fn repeat_reading(
        &mut self,
        epoch: u64,
        language: &str,
        cx: &mut App,
    ) -> anyhow::Result<()> {
        let Some(reader) = self.reader.as_ref().filter(|_| self.session.accepts(epoch)) else {
            return Ok(());
        };
        let kind = reader.progress.kind;
        let Some(script) = reader
            .progress
            .script
            .lock()
            .unwrap()
            .take_if(|s| s.menu.supports(language))
        else {
            return Ok(());
        };
        self.stop(epoch, cx)?;
        self.begin_reading(
            kind,
            Some(SelectionTarget::BeforeTrayMenu),
            Some(language.into()),
            Some(script),
            None,
            cx,
        )
    }
    fn begin_reading(
        &mut self,
        kind: ReadKind,
        target: Option<SelectionTarget>,
        language: Option<String>,
        repeat: Option<Script>,
        preview: Option<SpeedEdit>,
        cx: &mut App,
    ) -> anyhow::Result<()> {
        let pane = &self.shell.read(cx).inputs;
        if target == Some(SelectionTarget::Foreground) && !self.hotkey.enabled() {
            return Ok(());
        }
        let stage = self.session.stage();
        match read_action(
            stage == Stage::Active(Source::Reading),
            stage != Stage::Idle || pane.blocks_session(),
        ) {
            ReadAction::Stop => return self.stop(self.session.epoch(), cx),
            ReadAction::Ignore => return Ok(()),
            ReadAction::Start => (),
        }
        let Some(settings) = &pane.settings else {
            return Ok(());
        };
        let prefs = &settings.read;
        if target.is_some_and(|target| !prefs.accepts(kind, target, settings.binding.as_ref())) {
            return Ok(());
        }
        let Some(engine) = prefs.engine else {
            self.status(tr("请先选择朗读引擎"), cx);
            return Ok(());
        };
        let default_voice = prefs.plan.request.voice.is_none()
            && !prefs.policy.automatic
            && language.is_none()
            && (kind != ReadKind::Translate || prefs.voice_override.is_none())
            && (kind != ReadKind::Summary || prefs.policy.saved.summaries.is_empty());
        let backend = Arc::new(OnceLock::new());
        let progress = Progress::new(kind);
        let slot = SessionSlot::default();
        let token = slot.claim();
        let voice_scope = settings
            .services
            .bound(&format!("tts:{}", engine.id()))
            .map(|a| (a.id.clone(), a.revision));
        self.reader = Some(Reader {
            voice_scope,
            progress: progress.clone(),
            captions: prefs.plan.captions && !(engine.id() == "system" && default_voice),
            slot,
            backend: backend.clone(),
            started: None,
            caption: None,
        });
        let started = self.start(Instant::now(), Source::Reading, cx);
        if started.is_err() || self.session.stage() != Stage::Active(Source::Reading) {
            self.reader = None;
            return started;
        }
        let id = self.session.epoch();
        let jobs = self.jobs.as_ref().expect("reading needs settings");
        jobs.send(Job::Read(Request {
            preview,
            language,
            repeat,
            target,
            id,
            progress,
            token,
            backend,
            jobs: jobs.clone(),
        }))?;
        self.tray.reading_changed(true);
        self.later(HUD_POLL.as_millis() as u64, Event::ReadTick(id), cx);
        Ok(())
    }

    pub fn finish_reading(&mut self) -> anyhow::Result<()> {
        let Some(reader) = self.reader.take() else {
            return Ok(());
        };
        self.tray.reading_changed(false);
        if let Some(delta) = reader.finish() {
            self.record_reading(delta)?;
        }
        Ok(())
    }

    fn record_reading(&self, delta: TtsCounters) -> anyhow::Result<()> {
        if let Some(jobs) = &self.jobs {
            jobs.send(Job::ReadUsage(delta))?;
        }
        Ok(())
    }

    pub fn read_tick(
        &mut self,
        id: u64,
        started: Option<Started>,
        cx: &mut App,
    ) -> anyhow::Result<()> {
        if let Some(started) = started {
            // Esc may win the race with delivery of an accepted request.
            // Record that read once, without touching the next HUD or reader.
            if !self.session.accepts(id) {
                return started
                    .counters()
                    .map_or(Ok(()), |c| self.record_reading(c));
            }
            self.status(
                match &started {
                    Started::Preview => tr("正在试听 · Esc 停止"),
                    Started::Read(read) => match read.source {
                        ReadingSource::Selection => tr("朗读选中文字 · Esc 停止"),
                        ReadingSource::Clipboard => tr("朗读剪贴板 · Esc 停止"),
                    },
                },
                cx,
            );
            if let Some(reader) = &mut self.reader {
                if let Some(script) = reader.progress.script.lock().unwrap().as_ref() {
                    self.tray.allow_repeat(id, script.menu);
                }
                reader.started = Some(started);
                reader.captions &= reader.backend.get().is_some_and(|b| b.reports_progress());
                self.hud.update(cx, |view, _, cx| {
                    reader.prepare(&mut view.state);
                    reader.update(&mut view.state);
                    cx.notify();
                })?;
            }
            return Ok(());
        }
        let Some(reader) = &mut self.reader else {
            return Ok(());
        };
        if reader.started.is_none() || reader.slot.is_active() {
            self.hud.update(cx, |view, _, cx| {
                if reader.update(&mut view.state) {
                    cx.notify();
                }
            })?;
            self.later(HUD_POLL.as_millis() as u64, Event::ReadTick(id), cx);
        } else if let Some(reason) = reader.backend.get().and_then(|b| b.failure()) {
            report_speech(&self.bus, reader.voice_scope.take(), &reason);
            let err = ReadError::Engine(tts::TtsError::Backend(reason));
            self.bus
                .try_send(Event::Failed(id, error_message(reader.progress.kind, &err)))
                .ok();
        } else {
            if matches!(reader.started, Some(Started::Preview))
                && let Some(scope) = reader.voice_scope.take()
            {
                self.shell.update(cx, |s, _| s.verified_voice(scope));
            }
            let linger = lingers_after_read(reader.captions, reader.caption.as_ref());
            self.finish_reading()?;
            self.session.end(id);
            self.status(tr("朗读结束"), cx);
            self.later(
                if linger { HUD_LINGER_MS } else { 0 },
                Event::Dismiss(id),
                cx,
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tts::read_session::{StagedText, test_support::Speech};

    #[test]
    fn local_reading_needs_one_complete_voice_or_size() {
        use tts::{neutts as neu, qwen_mlx as qwen};
        let available = |engine: Engine, files: &[&str]| engine.has_voice(|id| files.contains(&id));
        assert!(!available(Engine::NeuTts, &[neu::RUNTIME, neu::BASE, "ja"]));
        assert!(available(
            Engine::NeuTts,
            &[neu::RUNTIME, neu::BASE, "ja", neu::DICTIONARY]
        ));
        assert!(available(Engine::NeuTts, &[neu::RUNTIME, neu::BASE, "en"]));
        assert!(!available(Engine::QwenMlx, &[qwen::RUNTIME, qwen::LARGE]));
        assert!(available(
            Engine::QwenMlx,
            &[qwen::RUNTIME, qwen::DECODER, qwen::LARGE]
        ));
    }

    #[test]
    fn all_reading_modes_use_the_current_engines_preview_rate() {
        let mut settings = AppSettings {
            neutts_rate: 0.4,
            gemini_tts_rate: 0.55,
            mimo_tts_rate: 0.625,
            deepseek_tts_rate: 0.75,
            ..Default::default()
        };
        for (engine, rate) in [
            (Engine::NeuTts, 0.4),
            (Engine::Gemini, 0.55),
            (Engine::Mimo, 0.625),
            (Engine::DeepSeek, 0.75),
        ] {
            settings.tts_provider_type = engine.id().into();
            let preview = tts::voice::voice_request(&settings, String::new());
            assert_eq!(preview.rate, Some(rate));
            for kind in ReadKind::ALL {
                assert_eq!(
                    plan_for(kind, &mut settings.clone()).request.rate,
                    preview.rate
                );
            }
        }
    }

    #[test]
    fn qwen_uses_the_output_language_without_overwriting_the_reading_preference() {
        use voicex_core::settings::SummaryLanguage;
        let mut saved = AppSettings {
            tts_provider_type: tts::qwen_mlx::PROVIDER.into(),
            tts_translate_target_language: "ja".into(),
            qwen_tts_language: "de".into(),
            ui_language: "en-US".into(),
            ..Default::default()
        };
        saved
            .tts_translate_voice_overrides
            .insert(tts::voice::translate_voice_key(&saved), "Ono_Anna".into());
        let language = |kind, saved: &AppSettings| {
            let mut snapshot = saved.clone();
            let plan = plan_for(kind, &mut snapshot);
            let voice = if kind == ReadKind::Translate {
                "Ono_Anna"
            } else {
                "Serena"
            };
            assert_eq!(plan.request.voice.as_deref(), Some(voice));
            tts::qwen_mlx::Selection::from_settings(&snapshot).language
        };
        assert_eq!(language(ReadKind::Read, &saved), "de");
        assert_eq!(language(ReadKind::Translate, &saved), "ja");
        saved.tts_summary_language = SummaryLanguage::Ui;
        assert_eq!(language(ReadKind::Summary, &saved), "en-US");
        saved.tts_summary_language = SummaryLanguage::Fixed("zh-TW".into());
        assert_eq!(language(ReadKind::Summary, &saved), "zh-TW");
        saved.tts_summary_language = SummaryLanguage::Source;
        assert_eq!(language(ReadKind::Summary, &saved), "auto");
        assert_eq!(saved.qwen_tts_language, "de");
    }

    #[test]
    fn summary_progress_is_local_to_each_reading_and_can_include_the_clipboard() {
        let progress = Progress::new(ReadKind::Summary);
        let mut hud = HudSharedState::new();
        hud.presentation = HudPresentation::Caption;
        progress.source.set(ReadingSource::Clipboard).unwrap();
        *progress.phase.lock().unwrap() = ReadingPhase::Extracting(2, 3);
        progress.update(&mut hud);
        assert_eq!(hud.raw_display_text(), "正在提取要点 2/3 · 剪贴板");
        *progress.phase.lock().unwrap() = ReadingPhase::Merging;
        progress.update(&mut hud);
        assert_eq!(hud.raw_display_text(), "正在合并概要… · 剪贴板");
        let mut next = HudSharedState::new();
        next.presentation = HudPresentation::Caption;
        Progress::new(ReadKind::Translate).update(&mut next);
        assert_eq!(next.raw_display_text(), "翻译朗读");
        next.mode = HudMode::Error;
        assert!(next.shows_status_icon() && !next.is_caption());
        next.set_reading_level(f32::NAN);
        assert_eq!(next.reading_level, 0.);
    }

    #[test]
    fn menu_needs_no_shortcut_and_disabled_modes_release_their_keys() {
        use crate::inputs::Edit;
        use SelectionTarget::{BeforeTrayMenu, Foreground};
        let mut s = AppSettings::default();
        let dictation = Some(&crate::hotkey::default_binding());
        Edit::ReadingEnabled(ReadKind::Summary, true)
            .apply(&mut s)
            .unwrap();
        let prefs = Preferences::from_settings(&s).unwrap();
        assert!(prefs.accepts(ReadKind::Summary, BeforeTrayMenu, dictation));
        assert!(!prefs.accepts(ReadKind::Summary, Foreground, dictation));

        s.tts_summary_hotkey_config = Some(prefs.binding.as_ref().unwrap().to_storage());
        let prefs = Preferences::from_settings(&s).unwrap();
        assert!(prefs.accepts(ReadKind::Summary, BeforeTrayMenu, dictation));
        assert!(!prefs.accepts(ReadKind::Summary, Foreground, dictation));
        Edit::ReadingEnabled(ReadKind::Read, false)
            .apply(&mut s)
            .unwrap();
        let prefs = Preferences::from_settings(&s).unwrap();
        assert!(!prefs.accepts(ReadKind::Read, BeforeTrayMenu, dictation));
        assert!(!prefs.accepts(ReadKind::Read, Foreground, dictation));
        assert!(prefs.accepts(ReadKind::Summary, Foreground, dictation));
    }

    #[test]
    fn summary_has_no_implicit_binding_and_cannot_take_over_translation() {
        let mut s = AppSettings::default();
        let prefs = Preferences::from_settings(&s).unwrap();
        assert!(prefs.key(ReadKind::Summary).is_none());
        assert_eq!(
            prefs.key(ReadKind::Translate),
            Some(&Binding::default_translate_selection())
        );
        let edit = crate::inputs::Edit::Hotkey(
            crate::inputs::Shortcut::Reading(ReadKind::Summary).assign(),
            Some(Binding::default_translate_selection()),
        );
        s.tts_summary_enabled = true;
        assert!(edit.apply(&mut s).is_err());
    }

    #[test]
    fn a_saved_conflict_blocks_only_the_lower_priority_shortcut() {
        let mut prefs = Preferences::from_settings(&AppSettings {
            tts_summary_enabled: true,
            ..Default::default()
        })
        .unwrap();
        prefs.engine = Some(Engine::Edge);
        prefs.summary = prefs.translate.clone();
        let dictation = Some(&crate::hotkey::default_binding());
        assert!(prefs.conflicts(ReadKind::Summary, dictation));
        assert!(!prefs.conflicts(ReadKind::Read, dictation));
        assert!(!prefs.conflicts(ReadKind::Translate, dictation));
        assert!(prefs.conflicts(ReadKind::Read, prefs.binding.as_ref()));
        assert_eq!(
            prefs.keys(dictation),
            [
                (ReadKind::Read, prefs.binding.unwrap()),
                (ReadKind::Translate, prefs.translate.unwrap())
            ]
        );
    }

    #[test]
    fn summary_errors_preserve_the_stage_and_do_not_expose_provider_details() {
        let summary = |err| error_message(ReadKind::Summary, &err);
        let limit = ReadError::Stage(LlmStageError::TooLong {
            chars: 152,
            limit: 150,
        });
        assert_eq!(summary(limit), "原文 152 字符，超过概要上限 150");
        let engine = ReadError::Engine(tts::TtsError::Backend("private details".into()));
        assert_eq!(summary(engine), "概要朗读的语音合成失败");
        assert_eq!(
            summary(ReadError::Stage(LlmStageError::Summary("summary_echo"))),
            "模型返回了原文，未朗读"
        );
    }

    #[test]
    fn limit_precedes_synthesis_and_caption_tracks_playback_until_stop() {
        let backend = Arc::new(Speech::default());
        let settings = AppSettings {
            tts_read_max_chars: 3,
            tts_provider_type: PROVIDER_EDGE.into(),
            edge_tts_rate: 0.75,
            edge_tts_pitch_hz: 15,
            ..Default::default()
        };
        let prefs = Preferences::from_settings(&settings).unwrap();
        let slot = SessionSlot::default();
        let token = slot.claim();
        let plain = |_, text| Ok(StagedText::plain(text));
        let result = prefs.plan.clone().speak(
            (ReadingSource::Selection, "超过上限".into()),
            &token,
            &*backend,
            plain,
        );
        assert!(matches!(
            result,
            Err(ReadError::Stage(LlmStageError::TooLong { .. }))
        ));
        assert!(backend.requests.lock().unwrap().is_empty());
        let text = "《甲》";
        let started = prefs
            .plan
            .speak(
                (ReadingSource::Clipboard, text.into()),
                &token,
                &*backend,
                plain,
            )
            .unwrap();
        let req = backend.requests.lock().unwrap().pop().unwrap();
        assert_eq!(
            (req.rate, req.pitch_hz, req.piece_limit),
            (Some(0.75), Some(15), Some(CAPTION_PIECE_LIMIT))
        );
        let mut reader = Reader {
            voice_scope: None,
            progress: Progress::new(ReadKind::Read),
            backend: Arc::new(OnceLock::from(backend.clone() as Arc<dyn TtsBackend>)),
            started: Some(Started::Read(started)),
            slot,
            caption: None,
            captions: true,
        };
        let mut hud = HudSharedState::new();
        reader.prepare(&mut hud);
        assert_eq!(hud.mode, HudMode::ReadingPrepare);
        reader.update(&mut hud);
        assert!(hud.caption_text.is_empty());
        assert_eq!(hud.reading_source, ReadingSource::Clipboard);
        *backend.progress.lock().unwrap() = SpeechProgress::at(0, &[text.to_owned()]);
        reader.update(&mut hud);
        assert_eq!(hud.mode, HudMode::ReadingSpeak);
        assert_eq!(hud.raw_display_text(), text);
        backend.progress.lock().unwrap().take();
        reader.update(&mut hud);
        assert_eq!(hud.raw_display_text(), text);
        let stats = reader.finish().unwrap();
        assert!(token.is_cancelled());
        assert_eq!(
            (stats.read_count, stats.characters, stats.llm_count),
            (1, 3, 0)
        );
    }

    #[test]
    fn each_cloud_catalog_uses_its_saved_voice_family_without_a_key() {
        use crate::inputs::Edit;
        use voicex_core::settings::SeedTtsModel;
        let mut settings = AppSettings::default();
        for (engine, model) in [
            (Engine::Volcengine, "seed-tts-2.0"),
            (Engine::Volcengine, "doubao-seed-tts-3.0"),
            (Engine::Mimo, ""),
            (Engine::DeepSeek, ""),
            (Engine::AssemblyAi, ""),
            (Engine::Deepgram, ""),
            (Engine::OpenAi, ""),
            (Engine::Gemini, ""),
            (Engine::Azure, ""),
        ]
        .into_iter()
        .chain(tts::aliyun::models().map(|id| (Engine::Aliyun, id)))
        {
            Edit::Provider(engine).apply(&mut settings).unwrap();
            match engine {
                Engine::Aliyun => Edit::AliyunModel(model.into())
                    .apply(&mut settings)
                    .unwrap(),
                Engine::Volcengine => Edit::Seed(model.parse::<SeedTtsModel>().unwrap())
                    .apply(&mut settings)
                    .unwrap(),
                _ => (),
            }
            let read = Preferences::from_settings(&settings).unwrap();
            assert_eq!(read.engine, Some(engine));
            assert_eq!(read.key_saved(engine), Some(false));
            let backend = read.catalog(engine);
            let voices = backend.list_voices().unwrap();
            if backend.custom_voice_only() {
                assert_eq!(model, tts::aliyun::MODEL_COSYVOICE_V35);
                assert!(voices.is_empty());
            } else {
                assert!(
                    voices
                        .iter()
                        .any(|v| Some(&v.id) == read.plan.request.voice.as_ref()),
                    "{engine:?} {model}"
                );
            }
            assert!(read.voice_override.is_none());
            Edit::TranslateVoice("translated".into())
                .apply(&mut settings)
                .unwrap();
            let request = plan_for(ReadKind::Translate, &mut settings.clone()).request;
            assert_eq!(request.voice.as_deref(), Some("translated"));
            assert_ne!(read.plan.request.voice, request.voice);
        }
    }

    #[test]
    fn deepseek_speech_keys_follow_only_the_official_llm_origin() {
        let mut s = AppSettings {
            tts_provider_type: "deepseek".into(),
            llm_provider_type: "deepseek".into(),
            llm_deepseek_base_url: "https://api.deepseek.com:443/v1".into(),
            ..Default::default()
        };
        let edit = SpeechFields {
            setup: None,
            prompts: Prompts::from_settings(&s),
            voice_key: tts::voice::translate_voice_key(&s),
            key: "speech-fixture".into(),
            instruction: None,
            region: None,
            custom: [None, None],
        };
        edit.clone().apply(&mut s).unwrap();
        assert_eq!(Engine::DeepSeek.credential(&s), Some("speech-fixture"));
        s.llm_deepseek_api_key = "proxy-fixture".into();
        for url in [
            "https://proxy.invalid/v1",
            "https://api.deepseek.com:444",
            "http://api.deepseek.com",
            "https://api.deepseek.com@proxy.invalid",
        ] {
            s.llm_deepseek_base_url = url.into();
            assert!(edit.clone().apply(&mut s).is_err());
            assert!(Engine::DeepSeek.credential(&s).is_none());
            assert_eq!(
                llm::build_llm_config_from_settings(&s).api_key,
                "proxy-fixture"
            );
        }
    }

    #[test]
    fn a_stale_speech_draft_cannot_overwrite_a_different_models_voice() {
        use crate::inputs::Edit;
        let mut s = AppSettings {
            tts_provider_type: "aliyun".into(),
            aliyun_tts_model: tts::aliyun::MODEL_COSYVOICE_V35.into(),
            aliyun_tts_api_key: "saved".into(),
            ..Default::default()
        };
        let draft = SpeechFields {
            setup: None,
            prompts: Prompts::from_settings(&s),
            voice_key: tts::voice::translate_voice_key(&s),
            key: String::new(),
            instruction: Some("style".into()),
            region: None,
            custom: [Some("ordinary".into()), Some("translated".into())],
        };
        draft.clone().apply(&mut s).unwrap();
        assert_eq!(s.aliyun_tts_api_key, "saved");
        assert_eq!(s.aliyun_tts_voice_cosy_voice_v35, "ordinary");
        assert_eq!(
            plan_for(ReadKind::Translate, &mut s.clone())
                .request
                .voice
                .as_deref(),
            Some("translated")
        );
        let original = s.aliyun_tts_voice_qwen3.clone();
        Edit::AliyunModel(tts::aliyun::MODEL_QWEN3.into())
            .apply(&mut s)
            .unwrap();
        assert!(draft.apply(&mut s).is_err());
        assert_eq!(s.aliyun_tts_voice_qwen3, original);
    }
}

#[cfg(all(test, feature = "reading-llm-integration"))]
mod loopback;
