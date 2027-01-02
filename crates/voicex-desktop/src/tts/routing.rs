//! Offline voice and rate selection shared by the reader, settings and MP3 export.
use crate::tts::{
    self, TtsVoice, aliyun,
    reading::{ReadKind, output_language, speech_language, translation_voice},
};
use std::sync::Arc;
use voicex_core::settings::{
    ASSEMBLYAI_VOICES, AppSettings, ReadingVoices, SeedTtsModel, VoiceSpeed,
};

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
    pub fn backend(self, s: &AppSettings, _default_voice: bool) -> Arc<dyn tts::TtsBackend> {
        match self {
            #[cfg(target_os = "macos")]
            Self::System if _default_voice => Arc::new(tts::mac_say::MacSayBackend::new()),
            #[cfg(target_os = "macos")]
            Self::System => Arc::new(tts::mac_system::MacSystemBackend::new(
                crate::input_host::MainThread,
            )),
            Self::QwenMlx => Arc::new(tts::qwen_mlx::Backend::new(s)),
            Self::NeuTts => Arc::new(tts::neutts::Backend::new(
                tts::neutts::Selection::from_settings(s),
            )),
            _ => tts::voice::cloud_backend(self.id(), Some(s)).expect("registered cloud backend"),
        }
    }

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
    pub fn voice_installed(self, models: &[crate::asr::model_manager::ModelStatus]) -> bool {
        self.has_voice(|id| models.iter().any(|m| m.id == id && m.installed))
    }
    pub fn local_inventory(
        self,
        refresh: bool,
    ) -> Result<Vec<crate::asr::model_manager::ModelStatus>, String> {
        fn inventory<M: crate::asr::model_manager::LocalModel>(
            m: &crate::asr::model_manager::ModelManager<M>,
            refresh: bool,
        ) -> Result<Vec<crate::asr::model_manager::ModelStatus>, String> {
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
    pub fn id(self) -> &'static str {
        match self {
            #[cfg(target_os = "macos")]
            Self::System => "system",
            Self::QwenMlx => tts::qwen_mlx::PROVIDER,
            Self::NeuTts => tts::neutts::PROVIDER,
            Self::Edge => tts::reading::PROVIDER_EDGE,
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
}
mod defaults;
#[derive(Clone)]
pub struct Policy {
    defaults: defaults::Strategy,
    pub saved: ReadingVoices,
    pub automatic: bool,
    pub ui: String,
    pub summary: Option<String>,
    pub engine: Option<Engine>,
    pub base: String,
    seed3: bool,
    qwen: bool,
    qwen4: bool,
    english: String,
    legacy_neu: bool,
}
static QWEN: std::sync::LazyLock<Vec<&str>> = std::sync::LazyLock::new(|| {
    tts::qwen_mlx::LANGUAGES
        .iter()
        .map(|lang| lang.code)
        .collect()
});
const DEEPSEEK: &[&str] = &["zh", "yue", "en", "ja", "ko", "ms", "ar", "id", "th", "vi"];
const COMMON: &[&str] = &[
    "zh", "en", "ja", "ko", "fr", "de", "es", "pt", "ru", "it", "nl", "ar", "vi", "sv", "tr", "da",
    "fi",
];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Issue {
    Unsupported,
    Unknown,
    Missing,
}
pub struct Decision<'a> {
    pub id: &'a str,
    pub issue: Option<Issue>,
}
pub fn primary(v: &TtsVoice) -> &str {
    if v.name.contains("粤语") || v.language.eq_ignore_ascii_case("zh-HK") {
        "yue"
    } else {
        speech_language(&v.language)
    }
}

impl Policy {
    pub fn new(s: &AppSettings) -> Self {
        let engine = Engine::from_settings(s);
        let key = tts::voice::translate_voice_key(s);
        let mut saved = s
            .tts_voice_preferences
            .get(&key)
            .cloned()
            .unwrap_or_default();
        if let Some(id) = translation_voice(s, &key) {
            saved.translations.insert(
                speech_language(&s.tts_translate_target_language).into(),
                id.into(),
            );
        }
        let legacy = !s.tts_legacy_voice_target.is_empty();
        let fixed_default = s.tts_provider_type == "system"
            || (engine == Some(Engine::Aliyun)
                && s.aliyun_tts_model == aliyun::MODEL_COSYVOICE_V35);
        Self {
            defaults: defaults::strategy(engine, s),
            automatic: saved.automatic.unwrap_or(!legacy && !fixed_default),
            legacy_neu: legacy && engine == Some(Engine::NeuTts) && saved.automatic.is_none(),
            saved,
            engine,
            base: tts::voice::provider_voice(s).to_owned(),
            summary: output_language(ReadKind::Summary, s),
            ui: voicex_core::ui_locale::resolve_ui_locale(&s.ui_language),
            seed3: engine == Some(Engine::Volcengine) && s.volc_tts_model == SeedTtsModel::V3,
            qwen4: engine == Some(Engine::Aliyun)
                && s.aliyun_tts_model == aliyun::MODEL_QWEN_AUDIO_4,
            qwen: engine == Some(Engine::QwenMlx)
                || (engine == Some(Engine::Aliyun) && s.aliyun_tts_model == aliyun::MODEL_QWEN3),
            english: s.neutts_english_voice.clone(),
        }
    }
    pub fn apply_voice(
        &self,
        kind: ReadKind,
        locale: &str,
        voices: &[TtsVoice],
        settings: &mut AppSettings,
        preview: bool,
    ) -> Result<(), Issue> {
        let choice = self.resolve(kind, locale, voices, false);
        if let Some(issue @ (Issue::Missing | Issue::Unsupported)) = choice.issue {
            return Err(issue);
        }
        choice
            .id
            .clone_into(tts::voice::provider_voice_slot(settings));
        if self.engine == Some(Engine::AssemblyAi)
            && (kind != ReadKind::Read || settings.assemblyai_tts_language.is_empty() || preview)
            && let Some(v) = ASSEMBLYAI_VOICES
                .iter()
                .find(|v| v.locale == speech_language(locale))
        {
            settings.assemblyai_tts_language.clone_from(&v.language);
        }
        Ok(())
    }

    pub fn rate(
        &self,
        voice: &str,
        preview: Option<&VoiceSpeed>,
        locale: Option<&str>,
        undetected_text: Option<&str>,
    ) -> Option<f32> {
        let speed = preview.or_else(|| self.saved.speeds.get(voice))?;
        let code = locale.map(speech_language).or_else(|| {
            if speed.languages.is_empty() {
                return None;
            }
            tts::language::detect(undetected_text?)
        });
        speed
            .resolve(code.unwrap_or_default())
            .map(tts::voice::normalized_rate)
    }

    pub fn seed_requires_code(&self, l: &str) -> bool {
        self.seed3 && matches!(l, "da" | "sv" | "fi")
    }
    pub fn needs_detection(&self, kind: ReadKind) -> bool {
        if kind == ReadKind::Summary && !self.saved.summaries.is_empty() {
            return true;
        }
        if self.engine == Some(Engine::AssemblyAi) || self.seed3 {
            return true;
        }
        self.automatic
            && (!self.saved.languages.is_empty()
                || !matches!(self.engine, Some(Engine::OpenAi | Engine::Gemini)))
    }
    pub fn extra_languages(&self) -> &'static [&'static str] {
        match self.engine {
            Some(Engine::DeepSeek) => DEEPSEEK,
            _ if self.qwen => &QWEN,
            Some(Engine::OpenAi | Engine::Gemini) => COMMON,
            _ if self.seed3 || self.qwen4 => tts::reading::SPOKEN_LANGUAGES,
            _ => &[],
        }
    }
    pub fn compatible(&self, v: &TtsVoice, l: &str) -> bool {
        if primary(v) == l || v.secondary.iter().any(|t| speech_language(t) == l) {
            return true;
        }
        if self.engine == Some(Engine::AssemblyAi) {
            return ASSEMBLYAI_VOICES.iter().any(|x| x.locale == l);
        }
        if self.qwen
            && (v.language.contains("-x-")
                || v.name.contains("粤语")
                || matches!(v.id.as_str(), "Dylan" | "Sunny" | "Jada"))
        {
            return false;
        }
        if self.engine == Some(Engine::Azure)
            && v.secondary.is_empty()
            && matches!(
                v.id.as_str(),
                "zh-CN-XiaoyuMultilingualNeural"
                    | "zh-CN-XiaoxiaoMultilingualNeural"
                    | "zh-CN-YunfanMultilingualNeural"
            )
            && l == "en"
        {
            return true;
        }
        self.extra_languages().contains(&l)
    }
    pub fn selected(&self, kind: ReadKind, l: &str) -> Option<&str> {
        match kind {
            ReadKind::Translate => &self.saved.translations,
            ReadKind::Summary => &self.saved.summaries,
            ReadKind::Read => &self.saved.languages,
        }
        .get(l)
        .map(String::as_str)
    }
    pub fn resolve<'a>(
        &'a self,
        kind: ReadKind,
        locale: &str,
        voices: &'a [TtsVoice],
        follow: bool,
    ) -> Decision<'a> {
        let l = speech_language(locale);
        let auto = self.automatic || self.legacy_neu && kind != ReadKind::Read;
        let task = if kind != ReadKind::Read && !follow {
            self.selected(kind, l)
        } else {
            None
        };
        let preferred = task.or_else(|| {
            if auto && !(kind == ReadKind::Read && follow) {
                self.selected(ReadKind::Read, l)
            } else {
                None
            }
        });
        let mut id = preferred.unwrap_or(&self.base);
        let mut found = voices.iter().find(|v| v.id == id);
        // Never replace an unlisted personal voice based on a partial catalogue.
        let private = matches!(
            self.engine,
            Some(Engine::Aliyun | Engine::Azure | Engine::Edge)
        ) && !id.is_empty()
            && found.is_none_or(|v| v.language.is_empty());
        if auto
            && !private
            && preferred.is_none()
            && let Some(best) = self.recommend(l, found, voices)
        {
            id = &best.id;
            found = Some(best);
        }
        let issue = if found.is_some_and(|v| self.compatible(v, l))
            || self.engine == Some(Engine::Deepgram)
                && l == "zh"
                && found.is_some_and(|v| primary(v) == "yue")
                && (preferred.is_some() || !auto)
        {
            None
        } else if found.is_none()
            && !voices.is_empty()
            && !id.is_empty()
            && !matches!(
                self.engine,
                Some(Engine::Edge | Engine::Azure | Engine::Aliyun)
            )
        {
            Some(Issue::Missing)
        } else if matches!(
            self.engine,
            Some(
                Engine::NeuTts
                    | Engine::Deepgram
                    | Engine::DeepSeek
                    | Engine::AssemblyAi
                    | Engine::QwenMlx
            )
        ) {
            Some(Issue::Unsupported)
        } else {
            Some(Issue::Unknown)
        };
        Decision { id, issue }
    }
}

// Edge's live list is a network operation, never call it from the read path.
static EDGE: std::sync::LazyLock<Vec<TtsVoice>> = std::sync::LazyLock::new(|| {
    [
        ("zh-CN", "Xiaoxiao"),
        ("en-US", "Jenny"),
        ("ja-JP", "Nanami"),
        ("ko-KR", "SunHi"),
        ("fr-FR", "Denise"),
        ("de-DE", "Katja"),
        ("es-ES", "Elvira"),
        ("ru-RU", "Svetlana"),
        ("pt-BR", "Francisca"),
        ("it-IT", "Elsa"),
        ("nl-NL", "Colette"),
        ("zh-HK", "HiuMaan"),
        ("zh-CN", "Yunxi"),
        ("zh-CN", "Xiaoyi"),
        ("zh-TW", "HsiaoChen"),
    ]
    .iter()
    .map(|&(locale, name)| TtsVoice {
        id: format!("{locale}-{name}Neural"),
        language: locale.into(),
        name: name.into(),
        secondary: Vec::new(),
    })
    .collect()
});
pub fn edge_presets() -> Vec<TtsVoice> {
    EDGE.clone()
}

/// Keep the network-backed Edge list off the reading and export paths.
pub fn inventory(engine: Engine, settings: &AppSettings) -> Vec<TtsVoice> {
    if engine == Engine::Edge {
        return edge_presets();
    }
    engine
        .backend(settings, false)
        .list_voices()
        .unwrap_or_else(|e| {
            log::warn!("Local voice list unavailable: {e}");
            Vec::new()
        })
}
