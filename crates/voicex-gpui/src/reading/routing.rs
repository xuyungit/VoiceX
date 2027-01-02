pub use crate::tts::routing::*;

pub trait IssueExt {
    fn blocked_label(self) -> Option<&'static str>;
    fn message(self) -> &'static str;
}
impl IssueExt for Issue {
    fn blocked_label(self) -> Option<&'static str> {
        use crate::i18n::tr;
        match self {
            Self::Unsupported => Some(tr("不支持此语言")),
            Self::Missing => Some(tr("已保存的音色不可用")),
            Self::Unknown => None,
        }
    }
    fn message(self) -> &'static str {
        use crate::i18n::tr;
        match self {
            Self::Unsupported => tr("当前音色或模型不支持此语言，请更换音色或模型。"),
            Self::Unknown => tr("此音色的语言支持尚未确认，请先试听。"),
            Self::Missing => tr("已保存的音色不可用，请重新选择。"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{inputs::Edit, tts};
    use tts::{
        TtsVoice, aliyun,
        reading::{ReadKind, speech_language, translation_voice},
    };
    use voicex_core::settings::{AppSettings, ReadingVoices, SeedTtsModel};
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
