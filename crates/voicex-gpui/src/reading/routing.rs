//! The same rules drive settings, fixed-sentence previews and the live worker.
//! No credential, selected text or catalogue refresh belongs in a policy.
use super::{
    AppSettings, Engine, ReadKind, output_language, speech_language, translation_voice, tts,
};
use tts::{TtsVoice, aliyun};
use voicex_core::settings::{ASSEMBLYAI_VOICES, ReadingVoices, SeedTtsModel};

mod defaults;
#[derive(Clone)]
pub(crate) struct Policy {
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
impl Issue {
    pub fn blocked_label(self) -> Option<&'static str> {
        use crate::i18n::tr;
        match self {
            Self::Unsupported => Some(tr("不支持此语言")),
            Self::Missing => Some(tr("已保存的音色不可用")),
            Self::Unknown => None,
        }
    }
    pub fn message(self) -> &'static str {
        use crate::i18n::tr;
        match self {
            Self::Unsupported => tr("当前音色或模型不支持此语言，请更换音色或模型。"),
            Self::Unknown => tr("此音色的语言支持尚未确认，请先试听。"),
            Self::Missing => tr("已保存的音色不可用，请重新选择。"),
        }
    }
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
    // A manual retry always asks for a language-specific voice, even in fixed mode.
    pub(super) fn repeat_menu(
        mut self,
        kind: ReadKind,
        voices: &[TtsVoice],
        settings: &AppSettings,
    ) -> super::RepeatMenu {
        self.automatic = true;
        let mut local = (self.engine == Some(Engine::NeuTts))
            .then(|| tts::neutts::Selection::from_settings(settings));
        super::RepeatMenu {
            cloud: tts::voice::is_cloud_provider(&settings.tts_provider_type),
            languages: std::array::from_fn(|i| {
                let code = super::SPOKEN_LANGUAGES[i];
                let choice = self.resolve(kind, code, voices, false);
                if choice.issue.is_some() {
                    return false;
                }
                if let Some(selection) = &mut local {
                    choice.id.clone_into(&mut selection.main);
                    return tts::neutts::models().is_ok_and(|m| selection.check(m).is_ok());
                }
                true
            }),
        }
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
            _ if self.seed3 || self.qwen4 => super::SPOKEN_LANGUAGES,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inputs::Edit;
    #[test]
    fn qwen4_uses_native_defaults_and_keeps_the_reader_for_other_languages() {
        let s = AppSettings {
            tts_provider_type: "aliyun".into(),
            aliyun_tts_model: aliyun::MODEL_QWEN_AUDIO_4.into(),
            ..Default::default()
        };
        let voices = inventory(Engine::Aliyun, &s);
        let policy = Policy::new(&s);
        for (language, expected) in [
            ("zh-CN", "suhuaining_v4"),
            ("en", "Claire_v4"),
            ("ja", "suhuaining_v4"),
            ("yue", "suhuaining_v4"),
        ] {
            let choice = policy.resolve(ReadKind::Read, language, &voices, false);
            assert_eq!(choice.issue, None);
            assert_eq!(choice.id, expected);
        }
    }

    #[test]
    fn one_language_can_have_three_voices_and_clear_only_one() {
        let mut s = AppSettings {
            tts_provider_type: "edge".into(),
            tts_translate_target_language: "en".into(),
            ..Default::default()
        };
        let mut voices = edge_presets();
        for (kind, id) in [
            (ReadKind::Read, "Ryan"),
            (ReadKind::Translate, "Aria"),
            (ReadKind::Summary, "Guy"),
        ] {
            voices.push(TtsVoice {
                id: id.into(),
                name: id.into(),
                language: "en-US".into(),
                secondary: vec![],
            });
            Edit::VoiceFor(kind, "en".into(), id.into())
                .apply(&mut s)
                .unwrap();
        }
        let selected = |s: &AppSettings, kind, lang| {
            Policy::new(s)
                .resolve(kind, lang, &voices, false)
                .id
                .to_string()
        };
        assert_eq!(selected(&s, ReadKind::Read, "en"), "Ryan");
        assert_eq!(selected(&s, ReadKind::Summary, "en-US"), "Guy");
        assert_eq!(
            selected(&s, ReadKind::Translate, "ja"),
            "ja-JP-NanamiNeural"
        );
        assert_eq!(selected(&s, ReadKind::Translate, "en"), "Aria");
        Edit::TranslateVoice(String::new()).apply(&mut s).unwrap();
        assert_eq!(selected(&s, ReadKind::Translate, "en"), "Ryan");
        Edit::AutomaticVoice(false).apply(&mut s).unwrap();
        assert_eq!(selected(&s, ReadKind::Translate, "en"), s.edge_tts_voice);
        assert_eq!(selected(&s, ReadKind::Summary, "en"), "Guy");
    }
    #[test]
    fn both_chinese_writing_systems_share_one_spoken_preference() {
        let mut s = AppSettings {
            tts_provider_type: "edge".into(),
            ..Default::default()
        };
        Edit::VoiceFor(
            ReadKind::Read,
            "zh-TW".into(),
            "zh-TW-HsiaoChenNeural".into(),
        )
        .apply(&mut s)
        .unwrap();
        let p = Policy::new(&s);
        assert_eq!(p.saved.languages.len(), 1);
        for tag in ["zh", "zh-CN", "zh-TW"] {
            assert_eq!(
                p.resolve(ReadKind::Read, tag, &edge_presets(), false).id,
                "zh-TW-HsiaoChenNeural"
            );
        }
    }
    #[test]
    fn sizes_and_model_families_do_not_share_language_or_task_choices() {
        let mut s = AppSettings::default();
        for (provider, a, b) in [
            ("openai", "gpt-realtime-2.1-mini", "gpt-realtime-2.1"),
            (
                "gemini",
                "gemini-3.8-flash-lite-tts",
                "gemini-3.8-flash-tts",
            ),
            (tts::qwen_mlx::PROVIDER, "0.6b", "1.7b"),
            ("aliyun", aliyun::MODEL_QWEN3, aliyun::MODEL_QWEN_AUDIO_31),
            ("volcengine", "seed-tts-2.0", "doubao-seed-tts-3.0"),
            ("deepgram", "aura-2", "flux"),
        ] {
            s.tts_provider_type = provider.into();
            let change = |s: &mut AppSettings, m: &str| match provider {
                "openai" => s.openai_tts_model = m.into(),
                "gemini" => s.gemini_tts_model = m.into(),
                "aliyun" => s.aliyun_tts_model = m.into(),
                "volcengine" => s.volc_tts_model = m.parse().unwrap(),
                "deepgram" => {
                    s.deepgram_tts_model = if m == "flux" {
                        voicex_core::settings::DeepgramTtsModel::Flux
                    } else {
                        voicex_core::settings::DeepgramTtsModel::Aura2
                    }
                }
                _ => s.qwen_tts_model = m.into(),
            };
            change(&mut s, a);
            for kind in [ReadKind::Read, ReadKind::Summary, ReadKind::Translate] {
                Edit::VoiceFor(kind, "en".into(), "first".into())
                    .apply(&mut s)
                    .unwrap();
            }
            Edit::PinVoiceLanguage("ja".into(), true)
                .apply(&mut s)
                .unwrap();
            Edit::AutomaticVoice(false).apply(&mut s).unwrap();
            let saved = Policy::new(&s).saved;
            change(&mut s, b);
            assert_eq!(
                Policy::new(&s).saved,
                ReadingVoices::default(),
                "{provider}"
            );
            Edit::VoiceFor(ReadKind::Read, "en".into(), "second".into())
                .apply(&mut s)
                .unwrap();
            change(&mut s, a);
            assert_eq!(Policy::new(&s).saved, saved);
        }
    }
    #[test]
    fn previous_shared_keys_follow_only_the_model_on_that_connection() {
        let mut raw = serde_json::json!({
            "ttsProviderType":"openai","openaiTtsModel":"gpt-realtime-2.1",
            "ttsTranslateTargetLanguage":"ja","ttsTranslateVoiceOverrides":{"openai":"ash"},
            "ttsVoicePreferences":{"openai":{"languages":{"en":"coral","zh-CN":"ash","zh-TW":"alloy"}}},
            "services":AppSettings::default().services,
        });
        raw["services"]["preferences"] = serde_json::json!({
            "tts:gemini/account":{"geminiTtsModel":"gemini-3.8-flash-tts","voices/gemini":{"summaries":{"fr":"Kore"}}}
        });
        let mut s = voicex_core::storage::decode_settings(raw).unwrap();
        assert_eq!(Policy::new(&s).saved.languages["en"], "coral");
        assert_eq!(Policy::new(&s).saved.languages["zh"], "ash");
        assert_eq!(Policy::new(&s).saved.languages.len(), 2);
        assert_eq!(Policy::new(&s).saved.translations["ja"], "ash");
        assert_eq!(
            s.services.preferences["tts:gemini/account"]["voices/gemini:gemini-3.8-flash-tts"]["summaries"]
                ["fr"],
            "Kore"
        );
        s.openai_tts_model = "gpt-realtime-2.1-mini".into();
        assert_eq!(Policy::new(&s).saved, ReadingVoices::default());
    }

    #[test]
    fn native_reference_then_user_choice_then_reset() {
        let mut s = AppSettings {
            tts_provider_type: tts::qwen_mlx::PROVIDER.into(),
            ..Default::default()
        };
        let rows = inventory(Engine::QwenMlx, &s);
        let id = |s: &AppSettings, code| {
            Policy::new(s)
                .resolve(ReadKind::Read, code, &rows, false)
                .id
                .to_string()
        };
        assert_eq!(id(&s, "en"), "Ryan");
        assert_eq!(id(&s, "ja"), "Ono_Anna");
        assert_eq!(id(&s, "ko"), "Sohee");
        assert_eq!(id(&s, "fr"), "Serena");
        Edit::VoiceFor(ReadKind::Read, "en".into(), "Aiden".into())
            .apply(&mut s)
            .unwrap();
        assert_eq!(id(&s, "en"), "Aiden");
        Edit::PinVoiceLanguage("en".into(), false)
            .apply(&mut s)
            .unwrap();
        assert_eq!(id(&s, "en"), "Ryan");
        assert!(Policy::new(&s).saved.languages.is_empty());
    }

    #[test]
    fn legacy_translation_and_fixed_mode_survive_round_trip() {
        let mut s = voicex_core::storage::decode_settings(serde_json::json!({
            "ttsProviderType":"edge","ttsTranslateTargetLanguage":"ja","ttsTranslateVoiceOverrides":{"edge":"ja-JP-NanamiNeural"}
        })).unwrap();
        assert!(!Policy::new(&s).automatic);
        assert_eq!(translation_voice(&s, "edge"), Some("ja-JP-NanamiNeural"));
        Edit::Target("en".into()).apply(&mut s).unwrap();
        assert_eq!(translation_voice(&s, "edge"), None);
        Edit::TranslateVoice("en-US-JennyNeural".into())
            .apply(&mut s)
            .unwrap();
        let mut round =
            voicex_core::storage::decode_settings(serde_json::to_value(s).unwrap()).unwrap();
        Edit::Target("ja".into()).apply(&mut round).unwrap();
        assert_eq!(
            translation_voice(&round, "edge"),
            Some("ja-JP-NanamiNeural")
        );
    }
    #[test]
    fn catalogue_selection_stays_local_and_resolves_real_voice_ids() {
        for &engine in Engine::ALL {
            if engine.id() == "system" {
                continue;
            }
            let s = AppSettings {
                tts_provider_type: engine.id().to_owned(),
                ..Default::default()
            };
            let voices = inventory(engine, &s);
            let policy = Policy::new(&s);
            for locale in ["en", "zh-CN", "ja"] {
                let d = policy.resolve(ReadKind::Summary, locale, &voices, false);
                if d.issue.is_none() {
                    assert!(
                        voices
                            .iter()
                            .any(|v| v.id == d.id && policy.compatible(v, speech_language(locale))),
                        "{engine:?} {locale}"
                    );
                } else {
                    assert!(
                        matches!(
                            engine,
                            Engine::Mimo | Engine::Deepgram | Engine::Aliyun | Engine::Azure
                        ),
                        "{engine:?} {locale} {:?}",
                        d.issue
                    );
                }
            }
        }
    }

    #[test]
    fn same_speaker_when_supported_and_no_silent_fallback_between_models() {
        let mut s = AppSettings {
            tts_provider_type: "volcengine".into(),
            volc_tts_model: SeedTtsModel::V3,
            ..Default::default()
        };
        let p = Policy::new(&s);
        let voices = inventory(Engine::Volcengine, &s);
        assert_eq!(p.resolve(ReadKind::Read, "ja", &voices, false).id, p.base);
        s.tts_provider_type = "deepgram".into();
        s.deepgram_tts_model = voicex_core::settings::DeepgramTtsModel::Aura2;
        let voices = inventory(Engine::Deepgram, &s);
        assert_eq!(
            Policy::new(&s)
                .resolve(ReadKind::Translate, "zh-CN", &voices, false)
                .issue,
            Some(Issue::Unsupported)
        );
        let menu = Policy::new(&s).repeat_menu(ReadKind::Read, &voices, &s);
        assert!(menu.supports("ja") && !menu.supports("zh"));
        s.deepgram_tts_model = voicex_core::settings::DeepgramTtsModel::Flux;
        let voices = inventory(Engine::Deepgram, &s);
        let p = Policy::new(&s);
        let chosen = p.resolve(ReadKind::Summary, "zh-TW", &voices, false);
        let english = p.resolve(ReadKind::Read, "en", &voices, false);
        assert!(
            voices
                .iter()
                .any(|v| v.id == english.id && v.language == "en-US")
        );
        assert_ne!(chosen.id, "flux-manlok-zh");
        assert_eq!(chosen.issue, None);
    }
}
