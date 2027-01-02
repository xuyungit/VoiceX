//! Recommendations are catalogue IDs, never profile data. A missing preset is
//! skipped (regional catalogues differ). Keep the current speaker if it is
//! native, or when the model has no better native reference for this language.
use super::{AppSettings, Engine, Policy, SeedTtsModel, TtsVoice, aliyun, primary};
use voicex_core::settings::DeepgramTtsModel;

#[derive(Clone, Copy)]
pub(super) enum Strategy {
    SameSpeaker,
    Native(&'static [(&'static str, &'static str)]),
}

pub(super) fn strategy(engine: Option<Engine>, s: &AppSettings) -> Strategy {
    use Strategy::{Native, SameSpeaker};
    let Some(engine) = engine else {
        return SameSpeaker;
    };
    match engine {
        // SecondaryLocaleList is authoritative for an Azure voice. Seed 3
        // supports cross-language synthesis for its stock speakers.
        Engine::OpenAi | Engine::Gemini | Engine::DeepSeek | Engine::Azure => SameSpeaker,
        Engine::Volcengine if s.volc_tts_model == SeedTtsModel::V3 => SameSpeaker,
        Engine::Volcengine => Native(&[
            ("zh", "zh_female_vv_uranus_bigtts"),
            ("en", "en_male_tim_uranus_bigtts"),
            ("ja", "ja_male_yusuke_uranus_bigtts"),
            ("es", "es_male_mariano_uranus_bigtts"),
            ("pt", "pt_male_eduardo-s_uranus_bigtts"),
            ("it", "it_male_luca_uranus_bigtts"),
            ("ar", "ar_female_dina_uranus_bigtts"),
            ("id", "id_female_cesna_uranus_bigtts"),
            ("vi", "vi_female_f01507b_uranus_bigtts"),
            ("ms", "ms_male_hazeem_uranus_bigtts"),
            ("th", "th_male_angpao_uranus_bigtts"),
            ("fil", "tl_male_jonathan-palad_uranus_bigtts"),
        ]),
        Engine::QwenMlx => Native(&[
            ("zh", "Serena"),
            ("en", "Ryan"),
            ("ja", "Ono_Anna"),
            ("ko", "Sohee"),
        ]),
        Engine::Aliyun => match s.aliyun_tts_model.as_str() {
            aliyun::MODEL_QWEN3 => {
                Native(&[("zh", "Cherry"), ("en", "Jennifer"), ("yue", "Rocky")])
            }
            aliyun::MODEL_QWEN_AUDIO => Native(&[("zh", "longanfengyue"), ("en", "loongeva_v3.6")]),
            aliyun::MODEL_QWEN_AUDIO_31 => Native(&[("zh", "anxiaolan_v3.1"), ("en", "Abby_v3.1")]),
            aliyun::MODEL_QWEN_AUDIO_4 => Native(&[
                ("zh", voicex_core::settings::QWEN_AUDIO_4_DEFAULT_VOICE),
                ("en", "Claire_v4"),
            ]),
            aliyun::MODEL_COSYVOICE => Native(&[
                ("zh", "longanyang"),
                ("en", "loongabby_v3"),
                ("yue", "longjiaxin_v3"),
            ]),
            // No verified public catalogue for 3.5 or an unknown model.
            _ => SameSpeaker,
        },
        Engine::NeuTts => Native(&[
            ("zh", "mei"),
            ("ja", "haruka"),
            ("ko", "minji"),
            ("fr", "camille"),
            ("de", "lena"),
            ("it", "giulia"),
            ("es", "lucia"),
            ("pt", "beatriz"),
        ]),
        Engine::Mimo => Native(&[("zh", "mimo_default"), ("en", "Mia")]),
        Engine::Deepgram => match s.deepgram_tts_model {
            DeepgramTtsModel::Aura2 => Native(&[
                ("en", "aura-2-thalia-en"),
                ("de", "aura-2-aurelia-de"),
                ("es", "aura-2-aquila-es"),
                ("fr", "aura-2-agathe-fr"),
                ("it", "aura-2-cesare-it"),
                ("ja", "aura-2-ama-ja"),
                ("nl", "aura-2-beatrix-nl"),
            ]),
            DeepgramTtsModel::Flux => Native(&[
                ("zh", "flux-haoran-zh"),
                ("yue", "flux-manlok-zh"),
                // The first English entries are accent-specific. Prefer an en-US reference.
                ("en", "flux-meghan-en"),
                ("ja", "flux-ayumi-ja"),
                ("ko", "flux-eunji-ko"),
            ]),
        },
        // The bundled AssemblyAI list is ordered by the recommended native
        // speaker for each language. Voice and synthesis language are distinct.
        Engine::AssemblyAi => Native(&[]),
        Engine::Edge => Native(&[]), // shares the offline starter catalogue below
        #[cfg(target_os = "macos")]
        Engine::System => Native(&[]), // only installed voices
    }
}

impl Policy {
    pub(super) fn recommend<'a>(
        &self,
        language: &str,
        current: Option<&'a TtsVoice>,
        voices: &'a [TtsVoice],
    ) -> Option<&'a TtsVoice> {
        if current.is_some_and(|v| {
            primary(v) == language
                || matches!(self.defaults, Strategy::SameSpeaker) && self.compatible(v, language)
        }) {
            return current;
        }
        let preset = match self.defaults {
            Strategy::Native(_) if self.engine == Some(Engine::Edge) => super::EDGE
                .iter()
                .find(|v| primary(v) == language)
                .map(|v| v.id.as_str()),
            Strategy::Native(rows) => rows.iter().find(|(l, _)| *l == language).map(|(_, id)| *id),
            Strategy::SameSpeaker => None,
        };
        let mut best = None;
        let mut best_score = 0;
        for v in voices {
            if primary(v) != language
                || v.language.contains("-x-")
                || v.name.contains("方言")
                || self.qwen && matches!(v.id.as_str(), "Dylan" | "Sunny" | "Jada")
            {
                continue;
            }
            if preset == Some(v.id.as_str())
                || self.engine == Some(Engine::NeuTts) && language == "en" && v.id == self.english
            {
                return Some(v);
            }
            let score = if matches!(
                v.language.as_str(),
                "en-US" | "zh-CN" | "ja-JP" | "ko-KR" | "pt-BR" | "es-ES"
            ) {
                2
            } else {
                1
            };
            if score > best_score {
                best_score = score;
                best = Some(v);
            }
        }
        best.or_else(|| current.filter(|v| self.compatible(v, language)))
            .or_else(|| voices.iter().find(|v| self.compatible(v, language)))
    }
}

#[test]
fn native_recommendations_must_exist_in_the_corresponding_model() {
    let mut s = AppSettings::default();
    for &engine in Engine::ALL {
        s.tts_provider_type = engine.id().into();
        let verify = |s: &AppSettings| {
            if let Strategy::Native(rows) = strategy(Some(engine), s)
                && !rows.is_empty()
            {
                let catalog = super::inventory(engine, s);
                for &(code, id) in rows {
                    assert!(
                        catalog.iter().any(|v| v.id == id && primary(v) == code),
                        "{engine:?} {code} {id}"
                    );
                }
            }
        };
        match engine {
            Engine::Volcengine => {
                s.volc_tts_model = SeedTtsModel::V2;
                verify(&s);
            }
            Engine::Deepgram => {
                for model in [DeepgramTtsModel::Aura2, DeepgramTtsModel::Flux] {
                    s.deepgram_tts_model = model;
                    verify(&s);
                }
            }
            Engine::Aliyun => {
                for model in aliyun::models() {
                    s.aliyun_tts_model = model.into();
                    verify(&s);
                }
            }
            _ => verify(&s),
        }
    }
}
