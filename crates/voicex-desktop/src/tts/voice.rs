//! Map the active provider and model to saved voices and playback controls.

use crate::tts::aliyun::{AliyunBackend, AliyunConfig};
use crate::tts::azure::{AzureBackend, AzureConfig};
use crate::tts::deepseek::DeepSeekBackend;
use crate::tts::edge::EdgeBackend;
use crate::tts::mimo::{MimoBackend, MimoConfig};
use crate::tts::volcengine::{VolcengineBackend, VolcengineConfig};
use crate::tts::{AppSettings, TtsBackend, TtsRequest, aliyun, volcengine::SeedTtsModel};
use std::sync::Arc;
use voicex_core::settings::DeepgramTtsModel;

pub fn preview_sample(language: &str) -> &'static str {
    match language {
        "zh" => "你好，这是一段语音合成测试。",
        "yue" => "你好，聽日下晝三點開會，記得準時到。",
        "ar" => "مرحباً. سيبدأ الاجتماع غداً الساعة الثالثة بعد الظهر.",
        "bg" => "Здравейте. Срещата е утре в три следобед.",
        "bn" => "নমস্কার। আগামীকাল বিকেল তিনটায় সভা হবে।",
        "ca" => "Bon dia. La reunió és demà a les tres de la tarda.",
        "cs" => "Dobrý den. Schůzka je zítra ve tři odpoledne.",
        "da" => "Godmorgen. Mødet er i morgen klokken tre om eftermiddagen.",
        "el" => "Καλημέρα. Η συνάντηση είναι αύριο στις τρεις το απόγευμα.",
        "et" => "Tere. Koosolek on homme kell kolm pärastlõunal.",
        "fi" => "Hei. Kokous on huomenna kolmelta iltapäivällä.",
        "gu" => "નમસ્તે. કાલે બપોરે ત્રણ વાગ્યે બેઠક છે.",
        "hi" => "नमस्ते। बैठक कल दोपहर तीन बजे है।",
        "hr" => "Dobar dan. Sastanak je sutra u tri popodne.",
        "hu" => "Jó napot! Az értekezlet holnap délután háromkor lesz.",
        "id" => "Selamat pagi. Rapat akan dimulai besok pukul tiga sore.",
        "kn" => "ನಮಸ್ಕಾರ. ನಾಳೆ ಮಧ್ಯಾಹ್ನ ಮೂರು ಗಂಟೆಗೆ ಸಭೆ ಇದೆ.",
        "lt" => "Sveiki. Susitikimas vyks rytoj trečią valandą po pietų.",
        "lv" => "Labdien! Sanāksme notiks rīt trijos pēcpusdienā.",
        "mr" => "नमस्कार. उद्या दुपारी तीन वाजता बैठक आहे.",
        "ms" => "Selamat pagi. Mesyuarat akan diadakan esok pada pukul tiga petang.",
        "no" => "Hei. Møtet er i morgen klokken tre på ettermiddagen.",
        "pl" => "Dzień dobry. Spotkanie odbędzie się jutro o piętnastej.",
        "ro" => "Bună ziua. Ședința este mâine la trei după-amiază.",
        "ru" => "Здравствуйте. Встреча состоится завтра в три часа дня.",
        "sk" => "Dobrý deň. Stretnutie je zajtra o tretej popoludní.",
        "sl" => "Dober dan. Sestanek je jutri ob treh popoldne.",
        "sv" => "Hej. Mötet är i morgon klockan tre på eftermiddagen.",
        "ta" => "வணக்கம். நாளை பிற்பகல் மூன்று மணிக்குக் கூட்டம் நடைபெறும்.",
        "te" => "నమస్కారం. రేపు మధ్యాహ్నం మూడు గంటలకు సమావేశం ఉంది.",
        "th" => "สวัสดีครับ พรุ่งนี้มีประชุมตอนบ่ายสามโมง",
        "tl" | "fil" => "Magandang umaga. Bukas ang pulong natin sa alas tres ng hapon.",
        "tr" => "Merhaba. Toplantı yarın öğleden sonra saat üçte.",
        "uk" => "Добрий день. Зустріч відбудеться завтра о третій годині дня.",
        "ur" => "السلام علیکم۔ کل سہ پہر تین بجے اجلاس ہوگا۔",
        "vi" => "Xin chào. Cuộc họp bắt đầu lúc ba giờ chiều mai.",
        "ja" => "こんにちは。会議は明日の午後三時です。",
        "ko" => "안녕하세요. 내일 오후 세 시에 회의가 있습니다.",
        "fr" => "Bonjour. La réunion est prévue demain à quinze heures.",
        "de" => "Guten Morgen. Die Besprechung ist morgen um drei Uhr.",
        "es" => "Buenos días. La reunión es mañana a las tres.",
        "it" => "Buongiorno. La riunione è domani alle tre.",
        "pt" => "Bom dia. A reunião será amanhã às três.",
        "nl" => "Goedemorgen. De vergadering is morgen om drie uur.",
        _ => "Good morning. Please bring the latest report to the meeting.",
    }
}

pub fn cloud_backend(
    provider: &str,
    settings: Option<&AppSettings>,
) -> Option<Arc<dyn TtsBackend>> {
    cloud_backend_for_language(provider, settings, None)
}

/// Pass a known output locale without changing persistent voice settings.
pub fn cloud_backend_for_language(
    provider: &str,
    settings: Option<&AppSettings>,
    locale: Option<&str>,
) -> Option<Arc<dyn TtsBackend>> {
    let language = locale.map(super::reading::speech_language);
    Some(match provider {
        PROVIDER_EDGE => Arc::new(EdgeBackend::new()),
        PROVIDER_VOLCENGINE => {
            let mut config = VolcengineConfig::from_settings(settings?);
            if let Some(code) = language {
                config.language = code.to_owned();
            }
            Arc::new(VolcengineBackend::new(config))
        }
        PROVIDER_ALIYUN => {
            let mut backend = AliyunBackend::new(AliyunConfig::from_settings(settings?));
            if let Some(code) = language {
                backend.set_language(code);
            }
            Arc::new(backend)
        }
        PROVIDER_DEEPSEEK => Arc::new(DeepSeekBackend::new(
            settings?.speech_key("tts:deepseek").into(),
        )),
        PROVIDER_ASSEMBLYAI => Arc::new(super::assemblyai::Backend::new(settings?)),
        PROVIDER_DEEPGRAM => Arc::new(super::deepgram::Backend::new(settings?)),
        PROVIDER_OPENAI => Arc::new(super::openai::Backend::new(settings?)),
        PROVIDER_GEMINI => Arc::new(super::gemini::Backend::new(settings?)),
        PROVIDER_MIMO => Arc::new(MimoBackend::new(MimoConfig::from_settings(settings?))),
        PROVIDER_AZURE => Arc::new(AzureBackend::new(AzureConfig::from_settings(settings?))),
        _ => return None,
    })
}

/// Settings values selecting a cloud backend. Public so the file renderer
/// in the original host dispatches on the same strings the settings store.
pub const PROVIDER_VOLCENGINE: &str = "volcengine";
pub const PROVIDER_ALIYUN: &str = "aliyun";
pub const PROVIDER_ASSEMBLYAI: &str = "assemblyai";
pub const PROVIDER_DEEPGRAM: &str = "deepgram";
pub const PROVIDER_OPENAI: &str = "openai";
pub const PROVIDER_GEMINI: &str = "gemini";
pub const PROVIDER_MIMO: &str = "mimo";
pub const PROVIDER_DEEPSEEK: &str = "deepseek";
pub const PROVIDER_AZURE: &str = "azure";
pub use crate::tts::reading::PROVIDER_EDGE;

/// Whether `provider` names one of the network backends. The controller asks
/// this in several places — voice listing, request building — and a new cloud
/// provider that missed one of them would silently fall back to the system
/// voice there.
pub fn is_cloud_provider(provider: &str) -> bool {
    matches!(
        provider,
        PROVIDER_VOLCENGINE
            | PROVIDER_ALIYUN
            | PROVIDER_ASSEMBLYAI
            | PROVIDER_DEEPGRAM
            | PROVIDER_OPENAI
            | PROVIDER_GEMINI
            | PROVIDER_MIMO
            | PROVIDER_DEEPSEEK
            | PROVIDER_AZURE
            | PROVIDER_EDGE
    )
}

// Use the same field for a shared borrow (reading) and a mutable one (overrides).
// Seed, Deepgram and Aliyun voice IDs are specific to their model family.
macro_rules! selected_voice {
    ($s:ident, $($borrow:tt)+) => {
        match $s.tts_provider_type.as_str() {
            PROVIDER_VOLCENGINE => match $s.volc_tts_model {
                SeedTtsModel::V2 => $($borrow)+ $s.volc_tts_speaker,
                SeedTtsModel::V3 => $($borrow)+ $s.volc_tts_speaker_v3,
            },
            PROVIDER_ALIYUN => match $s.aliyun_tts_model.as_str() {
                aliyun::MODEL_QWEN_AUDIO => $($borrow)+ $s.aliyun_tts_voice_qwen_audio,
                aliyun::MODEL_QWEN_AUDIO_31 => $($borrow)+ $s.aliyun_tts_voice_qwen_audio31,
                aliyun::MODEL_QWEN_AUDIO_4 => $($borrow)+ $s.aliyun_tts_voice_qwen_audio4,
                aliyun::MODEL_COSYVOICE => $($borrow)+ $s.aliyun_tts_voice_cosy_voice,
                aliyun::MODEL_COSYVOICE_V35 => $($borrow)+ $s.aliyun_tts_voice_cosy_voice_v35,
                // Unknown saved model IDs follow aliyun::spec_for.
                _ => $($borrow)+ $s.aliyun_tts_voice_qwen3,
            },
            PROVIDER_ASSEMBLYAI => $($borrow)+ $s.assemblyai_tts_voice,
            PROVIDER_DEEPGRAM => match $s.deepgram_tts_model {
                DeepgramTtsModel::Aura2 => $($borrow)+ $s.deepgram_tts_voice,
                DeepgramTtsModel::Flux => $($borrow)+ $s.deepgram_tts_flux_voice,
            },
            PROVIDER_OPENAI => $($borrow)+ $s.openai_tts_voice,
            PROVIDER_GEMINI => $($borrow)+ $s.gemini_tts_voice,
            PROVIDER_MIMO => $($borrow)+ $s.mimo_tts_voice,
            PROVIDER_DEEPSEEK => $($borrow)+ $s.deepseek_tts_voice,
            PROVIDER_AZURE => $($borrow)+ $s.azure_tts_voice,
            PROVIDER_EDGE => $($borrow)+ $s.edge_tts_voice,
            super::qwen_mlx::PROVIDER => $($borrow)+ $s.qwen_tts_voice,
            super::neutts::PROVIDER => $($borrow)+ $s.neutts_voice,
            _ => $($borrow)+ $s.system_tts_voice_id,
        }
    };
}

/// Reading and preview use the same active voice.
pub fn provider_voice(settings: &AppSettings) -> &str {
    selected_voice!(settings, &)
}

/// Translation and file rendering apply their overrides to a settings snapshot.
pub fn provider_voice_slot(settings: &mut AppSettings) -> &mut String {
    selected_voice!(settings, &mut)
}

/// Seed 2.0 and Aura-2 retain the original provider keys for saved overrides.
pub fn translate_voice_key(settings: &AppSettings) -> String {
    if settings.tts_provider_type == PROVIDER_VOLCENGINE
        && settings.volc_tts_model == SeedTtsModel::V3
    {
        "volcengine:doubao-seed-tts-3.0".to_string()
    } else if settings.tts_provider_type == PROVIDER_DEEPGRAM
        && settings.deepgram_tts_model == DeepgramTtsModel::Flux
    {
        format!("{PROVIDER_DEEPGRAM}:{}", settings.deepgram_tts_model.id())
    } else {
        let provider = settings.tts_provider_type.as_str();
        let model = match provider {
            PROVIDER_ALIYUN => &settings.aliyun_tts_model,
            PROVIDER_OPENAI => &settings.openai_tts_model,
            PROVIDER_GEMINI => &settings.gemini_tts_model,
            super::qwen_mlx::PROVIDER => &settings.qwen_tts_model,
            _ => return provider.to_owned(),
        };
        format!("{provider}:{model}")
    }
}

/// Apply a nonblank translation override before backend selection. A missing
/// or blank override keeps the reading voice.
pub fn apply_translate_voice_override(settings: &mut AppSettings) -> Option<String> {
    let key = translate_voice_key(settings);
    let voice = crate::tts::reading::translation_voice(settings, &key)?.to_owned();
    provider_voice_slot(settings).clone_from(&voice);
    Some(voice)
}

/// Backends use 0.5 for normal speed. The UI and persisted overrides use percent.
pub fn normalized_rate(percent: u16) -> f32 {
    percent as f32 / 200.
}

pub fn speed_percent(rate: f32) -> u16 {
    (rate * 200.).round() as u16
}

/// Each provider stores its own normalized rate and volume. Compact system
/// voices use a pitch multiplier, while Edge uses a separate Hz offset.
pub fn voice_request(settings: &AppSettings, text: String) -> TtsRequest {
    let voice = provider_voice(settings);
    let (rate, volume, pitch) = match settings.tts_provider_type.as_str() {
        PROVIDER_VOLCENGINE => (
            Some(settings.volc_tts_rate),
            Some(settings.volc_tts_volume),
            None,
        ),
        PROVIDER_ALIYUN => (
            Some(settings.aliyun_tts_rate),
            Some(settings.aliyun_tts_volume),
            None,
        ),
        PROVIDER_AZURE => (
            Some(settings.azure_tts_rate),
            Some(settings.azure_tts_volume),
            None,
        ),
        super::qwen_mlx::PROVIDER => (
            Some(settings.qwen_tts_speed_percent as f32 / 200.),
            Some(settings.qwen_tts_volume),
            None,
        ),
        super::neutts::PROVIDER => (
            Some(settings.neutts_rate),
            Some(settings.neutts_volume),
            None,
        ),
        PROVIDER_DEEPGRAM => (
            Some(settings.deepgram_tts_rate),
            Some(settings.deepgram_tts_volume),
            None,
        ),
        PROVIDER_ASSEMBLYAI => (
            Some(settings.assemblyai_tts_rate),
            Some(settings.assemblyai_tts_volume),
            None,
        ),
        PROVIDER_OPENAI => (
            Some(settings.openai_tts_rate),
            Some(settings.openai_tts_volume),
            None,
        ),
        PROVIDER_GEMINI => (
            Some(settings.gemini_tts_rate),
            Some(settings.gemini_tts_volume),
            None,
        ),
        PROVIDER_DEEPSEEK => (
            Some(settings.deepseek_tts_rate),
            Some(settings.deepseek_tts_volume),
            None,
        ),
        PROVIDER_MIMO => (
            Some(settings.mimo_tts_rate),
            Some(settings.mimo_tts_volume),
            None,
        ),
        _ => return crate::tts::reading::builtin_voice_request(settings, text),
    };

    let rate = if settings.tts_model_speeds.is_empty() {
        rate
    } else {
        settings
            .tts_model_speeds
            .get(&translate_voice_key(settings))
            .copied()
            .map(normalized_rate)
            .or(rate)
    };
    TtsRequest {
        text,
        voice: (!voice.trim().is_empty()).then(|| voice.to_owned()),
        rate,
        volume,
        pitch,
        piece_limit: None,
        pitch_hz: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tts::reading::uses_say_voice;

    #[test]
    fn edge_translation_override_preserves_reading_parameters() {
        let mut settings = AppSettings {
            tts_provider_type: "edge".to_string(),
            edge_tts_rate: 0.75,
            edge_tts_pitch_hz: 25,
            edge_tts_volume: 0.6,
            ..Default::default()
        };
        settings.tts_translate_voice_overrides.insert(
            "edge".to_string(),
            "en-US-EmmaMultilingualNeural".to_string(),
        );
        apply_translate_voice_override(&mut settings);
        let request = voice_request(&settings, "hello".to_string());
        assert_eq!(
            request.voice.as_deref(),
            Some("en-US-EmmaMultilingualNeural")
        );
        assert_eq!(request.rate, Some(0.75));
        assert_eq!(request.pitch_hz, Some(25));
        assert_eq!(request.volume, Some(0.6));
        assert_eq!(request.pitch, None);
        assert!(is_cloud_provider("edge"));
        assert_eq!(settings.system_tts_voice_id, "");
    }

    /// Settings with the system engine selected. These tests pin that
    /// engine's request rules, which hold on every platform, while the default
    /// engine is `system` only where a system voice exists.
    fn system_voice_settings() -> AppSettings {
        AppSettings {
            tts_provider_type: "system".to_string(),
            ..AppSettings::default()
        }
    }

    #[test]
    fn an_unset_voice_means_engine_default_not_a_voice_named_empty() {
        let mut settings = system_voice_settings();
        assert!(settings.system_tts_voice_id.is_empty());
        assert_eq!(voice_request(&settings, "hi".to_string()).voice, None);

        settings.system_tts_voice_id = "com.apple.voice.compact.zh-CN.Tingting".to_string();
        assert_eq!(
            voice_request(&settings, "hi".to_string()).voice.as_deref(),
            Some("com.apple.voice.compact.zh-CN.Tingting")
        );
    }

    #[test]
    fn voice_parameters_reach_the_request_on_their_stored_scales() {
        // Empty system voice is the `say` path: rate still applies, volume and
        // pitch do not exist on that engine so they stay `None`.
        let settings = system_voice_settings();
        let request = voice_request(&settings, "hi".to_string());
        assert_eq!(request.rate, Some(0.5), "0.5 is the engine's 1x mark");
        assert_eq!(request.volume, None);
        assert_eq!(request.pitch, None);
    }

    #[test]
    fn a_listed_system_voice_keeps_pitch_and_volume() {
        // Compact AVSpeech voices honour both; sending them only then means a
        // value is never silently dropped on the `say` path.
        let mut settings = system_voice_settings();
        settings.system_tts_voice_id = "com.apple.voice.compact.zh-CN.Tingting".to_string();
        settings.system_tts_volume = 0.4;
        settings.system_tts_pitch = 1.2;
        let request = voice_request(&settings, "hi".to_string());
        assert_eq!(request.volume, Some(0.4));
        assert_eq!(request.pitch, Some(1.2));
    }

    #[test]
    fn each_provider_speaks_from_its_own_settings() {
        // The whole point of splitting them: tuning one engine must not move
        // the other. A shared value would force a compromise between engines
        // whose baseline speed and loudness differ.
        let mut settings = AppSettings {
            system_tts_voice_id: "com.apple.voice.compact.zh-CN.Tingting".to_string(),
            system_tts_rate: 0.9,
            system_tts_volume: 0.4,
            volc_tts_model: SeedTtsModel::V2,
            volc_tts_speaker: "zh_male_liufei_uranus_bigtts".to_string(),
            volc_tts_rate: 0.3,
            volc_tts_volume: 1.0,
            tts_provider_type: "system".to_string(),
            ..Default::default()
        };
        let local = voice_request(&settings, "hi".to_string());
        assert_eq!(
            local.voice.as_deref(),
            Some("com.apple.voice.compact.zh-CN.Tingting")
        );
        assert_eq!(local.rate, Some(0.9));
        assert_eq!(local.volume, Some(0.4));

        settings.tts_provider_type = "volcengine".to_string();
        let cloud = voice_request(&settings, "hi".to_string());
        assert_eq!(cloud.voice.as_deref(), Some("zh_male_liufei_uranus_bigtts"));
        assert_eq!(cloud.rate, Some(0.3));
        assert_eq!(cloud.volume, Some(1.0));
    }

    #[test]
    fn seed_models_keep_their_voices_and_share_playback_controls() {
        let mut settings = AppSettings {
            tts_provider_type: PROVIDER_VOLCENGINE.to_string(),
            volc_tts_speaker: "v2-reader".to_string(),
            volc_tts_speaker_v3: "v3-reader".to_string(),
            volc_tts_rate: 0.75,
            volc_tts_volume: 0.6,
            ..Default::default()
        };
        settings.tts_translate_voice_overrides.extend([
            ("volcengine".to_string(), "v2-translator".to_string()),
            (
                "volcengine:doubao-seed-tts-3.0".to_string(),
                "v3-translator".to_string(),
            ),
        ]);
        for (model, reader, translator) in [
            (SeedTtsModel::V2, "v2-reader", "v2-translator"),
            (SeedTtsModel::V3, "v3-reader", "v3-translator"),
        ] {
            settings.volc_tts_model = model;
            let reading = voice_request(&settings, "你好".to_string());
            assert_eq!(reading.voice.as_deref(), Some(reader));
            assert_eq!(reading.rate, Some(0.75));
            assert_eq!(reading.volume, Some(0.6));
            let mut translated = settings.clone();
            apply_translate_voice_override(&mut translated);
            let translation = voice_request(&translated, "Hello".to_string());
            assert_eq!(translation.voice.as_deref(), Some(translator));
        }
    }

    #[test]
    fn aliyun_reads_and_overrides_only_the_selected_family() {
        use crate::tts::aliyun::{
            MODEL_COSYVOICE, MODEL_COSYVOICE_V35, MODEL_QWEN_AUDIO, MODEL_QWEN_AUDIO_4,
            MODEL_QWEN_AUDIO_31, MODEL_QWEN3,
        };

        let mut settings = AppSettings {
            tts_provider_type: "aliyun".into(),
            aliyun_tts_voice_qwen3: "Dylan".into(),
            aliyun_tts_voice_qwen_audio: "longanfengyue".into(),
            aliyun_tts_voice_qwen_audio31: "xieshurou_v3.1".into(),
            aliyun_tts_voice_qwen_audio4: "chengshuyan_v4".into(),
            aliyun_tts_voice_cosy_voice: "longanyang".into(),
            aliyun_tts_voice_cosy_voice_v35: "cosyvoice-v3.5-flash-vd-test".into(),
            ..Default::default()
        };
        for (model, reader) in [
            (MODEL_QWEN3, "Dylan"),
            (MODEL_QWEN_AUDIO, "longanfengyue"),
            (MODEL_QWEN_AUDIO_31, "xieshurou_v3.1"),
            (MODEL_QWEN_AUDIO_4, "chengshuyan_v4"),
            (MODEL_COSYVOICE, "longanyang"),
            (MODEL_COSYVOICE_V35, "cosyvoice-v3.5-flash-vd-test"),
            // Unknown saved models use the Qwen3 voice but retain their own override key.
            ("unknown-model", "Dylan"),
        ] {
            settings.aliyun_tts_model = model.into();
            let mut translated = settings.clone();
            translated
                .tts_translate_voice_overrides
                .insert(format!("aliyun:{model}"), " translator ".into());
            apply_translate_voice_override(&mut translated);
            let voice = |s: &AppSettings| voice_request(s, String::new()).voice;
            assert_eq!(voice(&translated).as_deref(), Some("translator"), "{model}");
            assert_eq!(voice(&settings).as_deref(), Some(reader), "{model}");
        }
    }

    #[test]
    fn whitespace_only_voices_are_unset_without_rewriting_nonempty_ids() {
        let mut settings = AppSettings {
            tts_provider_type: "edge".into(),
            edge_tts_voice: "  ".into(),
            ..Default::default()
        };
        assert_eq!(voice_request(&settings, String::new()).voice, None);
        settings.edge_tts_voice = " Aria ".into();
        let request = voice_request(&settings, String::new());
        assert_eq!(request.voice.as_deref(), Some(" Aria "));
    }

    #[test]
    fn cloud_requests_have_no_system_pitch_multiplier() {
        for provider in ["volcengine", "aliyun", "azure", "mimo", "deepseek", "edge"] {
            let settings = AppSettings {
                tts_provider_type: provider.into(),
                ..Default::default()
            };
            assert_eq!(
                voice_request(&settings, String::new()).pitch,
                None,
                "{provider}"
            );
        }
    }

    #[test]
    fn an_azure_request_carries_its_own_voice_rate_and_volume() {
        let settings = AppSettings {
            tts_provider_type: "azure".to_string(),
            azure_tts_voice: "zh-CN-XiaoxiaoNeural".to_string(),
            azure_tts_rate: 0.75,
            azure_tts_volume: 0.6,
            ..Default::default()
        };

        let request = voice_request(&settings, "hi".to_string());
        assert_eq!(request.voice.as_deref(), Some("zh-CN-XiaoxiaoNeural"));
        assert_eq!(request.rate, Some(0.75));
        assert_eq!(request.volume, Some(0.6));
    }

    #[test]
    fn translation_overrides_the_voice_but_keeps_the_engine_playback_settings() {
        let mut settings = AppSettings {
            mimo_tts_voice: "冰糖".into(),
            mimo_tts_rate: 0.625,
            mimo_tts_volume: 0.7,
            deepseek_tts_voice: "stella".into(),
            deepseek_tts_rate: 0.4,
            deepseek_tts_volume: 0.4,
            ..Default::default()
        };
        for (provider, voice, volume, rate) in [
            ("mimo", "冰糖", 0.7, 0.625),
            ("deepseek", "stella", 0.4, 0.4),
        ] {
            settings.tts_provider_type = provider.into();
            let request = voice_request(&settings, String::new());
            assert_eq!(request.voice.as_deref(), Some(voice));
            assert_eq!(request.rate, Some(rate));
            assert_eq!(request.volume, Some(volume));
            settings
                .tts_translate_voice_overrides
                .insert(provider.into(), "translator".into());
            let mut translated = settings.clone();
            apply_translate_voice_override(&mut translated);
            let request = voice_request(&translated, String::new());
            assert_eq!(request.voice.as_deref(), Some("translator"));
            assert_eq!(request.rate, Some(rate));
            assert_eq!(request.volume, Some(volume));
        }
    }

    #[test]
    fn a_missing_or_blank_override_keeps_the_reading_voice() {
        let mut settings = AppSettings {
            tts_provider_type: "volcengine".to_string(),
            volc_tts_model: SeedTtsModel::V2,
            volc_tts_speaker: "reader".to_string(),
            ..Default::default()
        };
        assert_eq!(apply_translate_voice_override(&mut settings), None);
        assert_eq!(settings.volc_tts_speaker, "reader");

        settings
            .tts_translate_voice_overrides
            .insert("volcengine".to_string(), "   ".to_string());
        assert_eq!(apply_translate_voice_override(&mut settings), None);
        assert_eq!(settings.volc_tts_speaker, "reader");
    }

    #[test]
    fn an_override_lands_on_the_providers_own_voice_field() {
        let mut settings = AppSettings {
            tts_provider_type: "aliyun".to_string(),
            aliyun_tts_model: aliyun::MODEL_COSYVOICE_V35.to_string(),
            aliyun_tts_voice_cosy_voice_v35: "reader".to_string(),
            aliyun_tts_voice_cosy_voice: "other-family".to_string(),
            ..Default::default()
        };
        settings.tts_translate_voice_overrides.insert(
            format!("aliyun:{}", aliyun::MODEL_COSYVOICE_V35),
            "translator".to_string(),
        );
        // A key for a different model must not apply.
        settings.tts_translate_voice_overrides.insert(
            format!("aliyun:{}", aliyun::MODEL_COSYVOICE),
            "wrong".to_string(),
        );

        assert_eq!(
            apply_translate_voice_override(&mut settings).as_deref(),
            Some("translator")
        );
        assert_eq!(settings.aliyun_tts_voice_cosy_voice_v35, "translator");
        assert_eq!(settings.aliyun_tts_voice_cosy_voice, "other-family");
        assert_eq!(
            voice_request(&settings, "x".to_string()).voice.as_deref(),
            Some("translator"),
            "the request is built from the overridden field"
        );
    }

    #[test]
    fn a_system_override_switches_say_to_avspeech() {
        // The empty reading voice means `say`; an override id can only be
        // spoken by AVSpeech, and that choice is made from the same field.
        let mut settings = system_voice_settings();
        assert!(uses_say_voice(&settings));
        settings.tts_translate_voice_overrides.insert(
            "system".to_string(),
            "com.apple.voice.compact.en-US.Samantha".to_string(),
        );
        apply_translate_voice_override(&mut settings);
        assert!(!uses_say_voice(&settings));
    }
}
