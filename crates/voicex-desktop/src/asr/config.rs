//! ASR configuration

use serde::{Deserialize, Serialize};

include!("dictionary_policy.rs");

fn dictionary_enabled(settings: &crate::asr::AppSettings) -> bool {
    let provider = match settings.asr_provider_type.as_str() {
        "gemini-live" => "gemini",
        provider => provider,
    };
    dictionary_preference(settings, provider).unwrap_or(false)
}

pub fn dictionary_channel(provider: &str) -> Option<&'static str> {
    DICTIONARY_POLICIES
        .get(provider)
        .map(|policy| policy.channel.as_str())
}

pub fn dictionary_preference(settings: &crate::asr::AppSettings, provider: &str) -> Option<bool> {
    if dictionary_channel(provider)? == "unsupported" {
        return None;
    }
    Some(
        settings
            .asr_dictionary_enabled
            .get(provider)
            .copied()
            .unwrap_or_else(|| match provider {
                "qwen-local" => settings.qwen_local_use_dictionary,
                "elevenlabs" => settings.elevenlabs_enable_keyterms,
                _ => default_dictionary_enabled(provider),
            }),
    )
}

pub use super::provider::{AsrPipelineMode, AsrProviderType};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ElevenLabsRecognitionMode {
    Realtime,
    Batch,
}

impl Default for ElevenLabsRecognitionMode {
    fn default() -> Self {
        Self::Realtime
    }
}

impl ElevenLabsRecognitionMode {
    pub fn from_str(value: &str) -> Self {
        match value {
            "batch" => Self::Batch,
            _ => Self::Realtime,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Realtime => "realtime",
            Self::Batch => "batch",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QwenRecognitionMode {
    Realtime,
    Batch,
}

impl Default for QwenRecognitionMode {
    fn default() -> Self {
        Self::Realtime
    }
}

impl QwenRecognitionMode {
    pub fn from_str(value: &str) -> Self {
        match value {
            "batch" => Self::Batch,
            _ => Self::Realtime,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PostRecordingBatchRefineMode {
    Off,
    BatchRefine,
}

impl Default for PostRecordingBatchRefineMode {
    fn default() -> Self {
        Self::Off
    }
}

impl PostRecordingBatchRefineMode {
    pub fn from_str(value: &str) -> Self {
        match value {
            "batch_refine" => Self::BatchRefine,
            _ => Self::Off,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::BatchRefine => "batch_refine",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsrProviderCapabilities {
    pub supports_realtime: bool,
    pub supports_realtime_with_final_pass: bool,
    pub supports_batch: bool,
    pub supports_post_recording_batch_refine: bool,
}

/// ASR service configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AsrConfig {
    pub provider_type: AsrProviderType,

    // Volcengine settings
    pub ws_url: String,
    #[serde(default)]
    pub volc_api_key_auth: bool,
    pub app_key: String,
    pub access_key: String,
    pub resource_id: String,

    // Google Cloud Speech-to-Text V2 settings
    pub google_api_key: String,
    pub google_project_id: String,
    pub google_language_code: String,
    pub google_location: String,
    pub google_endpointing: String,
    pub google_phrase_boost: f32,

    // DashScope Fun-ASR realtime settings
    pub funasr_api_key: String,
    pub funasr_model: String,
    pub funasr_ws_url: String,
    pub funasr_language: String,

    // Qwen Realtime ASR settings
    pub qwen_api_key: String,
    pub qwen_recognition_mode: QwenRecognitionMode,
    pub qwen_model: String,
    pub qwen_batch_model: String,
    pub qwen_ws_url: String,
    pub qwen_workspace_id: String,
    pub qwen_language: String,
    pub qwen_post_recording_refine: bool,
    pub qwen_vocabulary_id: String,
    pub qwen_hotword_weight: u32,
    pub qwen_semantic_punctuation_enabled: bool,
    pub qwen_native_polish: bool,
    #[serde(default)]
    pub qwen_pickup_scene: super::models::QwenPickupScene,
    pub qwen_max_sentence_silence_ms: u32,
    pub qwen_heartbeat: bool,

    // Gemini audio transcription settings
    pub gemini_api_key: String,
    pub gemini_model: String,
    pub gemini_live_model: String,
    pub gemini_language: String,
    pub gemini_post_recording_refine: PostRecordingBatchRefineMode,

    // Cohere Audio Transcription settings
    pub cohere_api_key: String,
    pub cohere_model: String,
    pub cohere_language: String,

    // OpenAI Audio Transcription settings
    pub openai_asr_api_key: String,
    pub openai_asr_model: String,
    pub openai_asr_refine_model: String,
    pub openai_asr_base_url: String,
    pub openai_asr_language: String,
    pub openai_asr_prompt: String,
    pub openai_asr_mode: String,
    pub openai_asr_delay: String,
    pub openai_asr_post_recording_refine: PostRecordingBatchRefineMode,

    // ElevenLabs Speech-to-Text settings
    pub elevenlabs_api_key: String,
    pub elevenlabs_recognition_mode: ElevenLabsRecognitionMode,
    pub elevenlabs_post_recording_refine: PostRecordingBatchRefineMode,
    pub elevenlabs_realtime_model: String,
    pub elevenlabs_batch_model: String,
    pub elevenlabs_language: String,
    pub elevenlabs_enable_keyterms: bool,

    pub assemblyai_api_key: String,
    pub assemblyai_region: String,
    pub assemblyai_model: String,
    pub assemblyai_language: String,
    pub assemblyai_preview: bool,

    // Deepgram streaming ASR
    pub deepgram_api_key: String,
    pub deepgram_model: String,
    pub deepgram_language: String,
    #[serde(default)]
    pub deepgram_language_hints: String,

    // Soniox real-time ASR settings
    pub soniox_api_key: String,
    pub soniox_model: String,
    pub soniox_language: String,
    pub soniox_max_endpoint_delay_ms: Option<u32>,

    // StepAudio ASR settings (HTTP + SSE batch transcription)
    pub stepaudio_api_key: String,
    pub stepaudio_model: String,
    pub stepaudio_base_url: String,
    pub stepaudio_language: String,

    pub deepseek_api_key: String,

    #[serde(default)]
    pub baidu_api_key: String,
    #[serde(default)]
    pub tencent_asr_app_id: String,
    #[serde(default)]
    pub tencent_asr_secret_id: String,
    #[serde(default)]
    pub tencent_asr_secret_key: String,
    #[serde(default)]
    pub tencent_asr_model: String,

    // Xiaomi MiMo ASR settings
    pub mimo_api_key: String,
    pub mimo_model: String,
    pub mimo_base_url: String,
    pub mimo_language: String,

    pub tinyasr_language: String,
    pub x_asr_threads: u8,
    pub x_asr_paths: u8,
    pub x_asr_hotword_score: f32,
    pub qwen_mlx_refresh_ms: u16,
    pub qwen_mlx_rollback_tokens: u8,
    pub qwen_mlx_matched_only: bool,

    // Local ASR via the `qwen-asr` CLI (Qwen3-ASR)
    pub qwen_local_model: String,
    pub qwen_local_language: String,
    pub qwen_local_use_dictionary: bool,

    // Cross-platform local ASR via bundled `transcribe.cpp` (GGUF)
    pub transcribe_local_model: String,
    pub transcribe_local_language: String,
    pub transcribe_local_use_dictionary: bool,

    // Local ASR via `coli`
    pub coli_command_path: String,
    pub coli_sensevoice_model_path: String,
    pub coli_language: String,
    pub coli_use_vad: bool,
    pub coli_asr_interval_ms: u32,
    pub coli_final_refinement_mode: crate::asr::ColiRefinementMode,
    pub coli_realtime: bool,

    // Audio config
    pub chunk_ms: u32,

    // Recognition config (Volcengine-specific)
    pub enable_nonstream: bool,
    #[serde(default)]
    pub volcengine_extended_hotwords: bool,
    pub show_utterances: bool,
    pub enable_accelerate_text: bool,
    pub accelerate_score: Option<u8>,
    pub enable_itn: bool,
    pub enable_punc: bool,
    pub enable_ddc: bool,
    pub model_name: String,

    // VAD config
    pub end_window_size: Option<u32>,
    pub force_to_speech_time: Option<u32>,

    // Hotwords
    pub hotwords: Vec<String>,
    // Context
    pub enable_context: bool,
    // Diagnostics
    pub enable_diagnostics: bool,
}

impl Default for AsrConfig {
    fn default() -> Self {
        Self {
            provider_type: AsrProviderType::default(),
            ws_url: super::models::VOLCENGINE_ASYNC.to_string(),
            volc_api_key_auth: false,
            app_key: String::new(),
            access_key: String::new(),
            resource_id: "volc.seedasr.sauc.duration".to_string(),
            google_api_key: String::new(),
            google_project_id: String::new(),
            google_language_code: "cmn-Hans-CN, en-US".to_string(),
            google_location: "us".to_string(),
            google_endpointing: "supershort".to_string(),
            google_phrase_boost: 8.0,
            funasr_api_key: String::new(),
            funasr_model: crate::asr::models::default_model("funasr"),
            funasr_ws_url: "wss://dashscope.aliyuncs.com/api-ws/v1/inference".to_string(),
            funasr_language: String::new(),
            qwen_api_key: String::new(),
            qwen_recognition_mode: QwenRecognitionMode::Realtime,
            qwen_model: crate::asr::models::default_model("qwen"),
            qwen_batch_model: crate::asr::models::default_model("qwenBatch"),
            qwen_ws_url: "wss://dashscope.aliyuncs.com/api-ws/v1/realtime".to_string(),
            qwen_workspace_id: String::new(),
            qwen_language: String::new(),
            qwen_post_recording_refine: false,
            qwen_vocabulary_id: String::new(),
            qwen_hotword_weight: 4,
            qwen_semantic_punctuation_enabled: false,
            qwen_native_polish: false,
            qwen_pickup_scene: Default::default(),
            qwen_max_sentence_silence_ms: 1300,
            qwen_heartbeat: false,
            gemini_api_key: String::new(),
            gemini_model: crate::asr::models::default_model("gemini"),
            gemini_live_model: crate::asr::models::default_model("geminiLive"),
            gemini_language: "auto".to_string(),
            gemini_post_recording_refine: PostRecordingBatchRefineMode::Off,
            cohere_api_key: String::new(),
            cohere_model: crate::asr::models::default_model("cohere"),
            cohere_language: "zh".to_string(),
            openai_asr_api_key: String::new(),
            openai_asr_model: crate::asr::models::default_model("openai"),
            openai_asr_refine_model: crate::asr::models::default_model("openaiRefine"),
            openai_asr_base_url: "https://api.openai.com/v1".to_string(),
            openai_asr_language: String::new(),
            openai_asr_prompt: String::new(),
            openai_asr_mode: "batch".to_string(),
            openai_asr_delay: String::new(),
            openai_asr_post_recording_refine: PostRecordingBatchRefineMode::Off,
            elevenlabs_api_key: String::new(),
            elevenlabs_recognition_mode: ElevenLabsRecognitionMode::Realtime,
            elevenlabs_post_recording_refine: PostRecordingBatchRefineMode::Off,
            elevenlabs_realtime_model: crate::asr::models::default_model("elevenlabsRealtime"),
            elevenlabs_batch_model: crate::asr::models::default_model("elevenlabsBatch"),
            elevenlabs_language: String::new(),
            elevenlabs_enable_keyterms: true,
            assemblyai_api_key: String::new(),
            assemblyai_region: "us".into(),
            assemblyai_model: super::models::default_model("assemblyai"),
            assemblyai_language: String::new(),
            assemblyai_preview: false,
            deepgram_api_key: String::new(),
            deepgram_model: crate::asr::models::default_model("deepgram"),
            deepgram_language: crate::asr::models::DEEPGRAM_LANGUAGE.into(),
            deepgram_language_hints: String::new(),
            soniox_api_key: String::new(),
            soniox_model: crate::asr::models::default_model("soniox"),
            soniox_language: String::new(),
            soniox_max_endpoint_delay_ms: None,
            stepaudio_api_key: String::new(),
            stepaudio_model: crate::asr::models::default_model("stepaudio"),
            stepaudio_base_url: "https://api.stepfun.com/v1".to_string(),
            stepaudio_language: "auto".to_string(),
            deepseek_api_key: String::new(),
            baidu_api_key: String::new(),
            tencent_asr_app_id: String::new(),
            tencent_asr_secret_id: String::new(),
            tencent_asr_secret_key: String::new(),
            tencent_asr_model: crate::asr::models::default_model("tencent"),
            mimo_api_key: String::new(),
            mimo_model: crate::asr::models::default_model("mimo"),
            mimo_base_url: "https://api.xiaomimimo.com/v1".to_string(),
            mimo_language: "auto".to_string(),
            tinyasr_language: voicex_core::settings::DEFAULT_TINYASR_LANGUAGE.into(),
            x_asr_threads: voicex_core::settings::DEFAULT_X_ASR_THREADS,
            x_asr_paths: voicex_core::settings::DEFAULT_X_ASR_PATHS,
            x_asr_hotword_score: voicex_core::settings::DEFAULT_X_ASR_HOTWORD_SCORE,
            qwen_mlx_refresh_ms: voicex_core::settings::DEFAULT_QWEN_MLX_REFRESH_MS,
            qwen_mlx_rollback_tokens: voicex_core::settings::DEFAULT_QWEN_MLX_ROLLBACK_TOKENS,
            qwen_mlx_matched_only: false,
            qwen_local_model: super::managed_models::default_model(),
            qwen_local_language: "Chinese".to_string(),
            qwen_local_use_dictionary: true,
            transcribe_local_model: super::transcribe_models::default_model(),
            transcribe_local_language: "Chinese".to_string(),
            transcribe_local_use_dictionary: true,
            coli_command_path: String::new(),
            coli_sensevoice_model_path: String::new(),
            coli_language: "auto".to_string(),
            coli_use_vad: true,
            coli_asr_interval_ms: 1000,
            coli_final_refinement_mode: crate::asr::ColiRefinementMode::Off,
            coli_realtime: true,
            chunk_ms: 100,
            enable_nonstream: false,
            volcengine_extended_hotwords: true,
            show_utterances: false,
            enable_accelerate_text: true,
            accelerate_score: Some(3),
            enable_itn: true,
            enable_punc: true,
            enable_ddc: true,
            model_name: "bigmodel".to_string(),
            end_window_size: Some(1400),
            force_to_speech_time: Some(3500),
            hotwords: Vec::new(),
            enable_context: false,
            enable_diagnostics: false,
        }
    }
}

impl super::funasr_client::FunAsrRealtimeClient {
    pub fn new(config: AsrConfig) -> Self {
        Self {
            valid: config.is_valid(),
            qwen: false,
            endpoint: super::funasr_client::inference_ws_url(&config.funasr_ws_url),
            config: super::funasr_client::InferenceConfig {
                model: config.funasr_model,
                api_key: config.funasr_api_key,
                language: config.funasr_language,
                hotwords: config.hotwords,
                enable_context: config.enable_context,
                ..Default::default()
            },
        }
    }
    pub fn new_qwen(config: AsrConfig) -> Self {
        Self {
            valid: config.is_valid(),
            qwen: true,
            endpoint: super::funasr_client::qwen_inference_ws_url(
                &config.qwen_ws_url,
                &config.qwen_workspace_id,
            ),
            config: super::funasr_client::InferenceConfig {
                model: config.qwen_model,
                api_key: config.qwen_api_key,
                language: config.qwen_language,
                hotwords: config.hotwords,
                enable_context: config.enable_context,
                qwen_native_polish: config.qwen_native_polish,
                qwen_pickup_scene: config.qwen_pickup_scene,
                qwen_semantic_punctuation_enabled: config.qwen_semantic_punctuation_enabled,
                qwen_max_sentence_silence_ms: config.qwen_max_sentence_silence_ms,
                qwen_heartbeat: config.qwen_heartbeat,
                qwen_vocabulary_id: config.qwen_vocabulary_id,
                qwen_hotword_weight: config.qwen_hotword_weight,
            },
        }
    }
}

impl From<AsrConfig> for super::qwen_client::QwenRealtimeConfig {
    fn from(config: AsrConfig) -> Self {
        Self {
            qwen_ws_url: config.qwen_ws_url,
            qwen_model: config.qwen_model,
            qwen_language: config.qwen_language,
            qwen_api_key: config.qwen_api_key,
            hotwords: config.hotwords,
            enable_diagnostics: config.enable_diagnostics,
        }
    }
}

impl AsrProviderType {
    pub fn for_service(id: &str, settings: &crate::asr::AppSettings) -> Self {
        match id {
            "google" => AsrProviderType::Google,
            "funasr" => AsrProviderType::FunAsr,
            "qwen" => AsrProviderType::Qwen,
            "gemini" if settings.gemini_recognition_mode == "realtime" => {
                AsrProviderType::GeminiLive
            }
            "gemini" => AsrProviderType::Gemini,
            "cohere" => AsrProviderType::Cohere,
            "openai" => AsrProviderType::OpenAI,
            "elevenlabs" => AsrProviderType::ElevenLabs,
            "assemblyai" => AsrProviderType::AssemblyAi,
            "deepgram" => AsrProviderType::Deepgram,
            "soniox" => AsrProviderType::Soniox,
            "stepaudio" => AsrProviderType::StepAudio,
            "mimo" => AsrProviderType::Mimo,
            "deepseek" => AsrProviderType::DeepSeek,
            "baidu" => AsrProviderType::Baidu,
            "tencent" => AsrProviderType::Tencent,
            "coli" => AsrProviderType::Coli,
            "tinyasr" => AsrProviderType::TinyAsr,
            "x-asr" => AsrProviderType::XAsr,
            "qwen-mlx" => AsrProviderType::QwenMlx,
            "qwen-local" => AsrProviderType::QwenLocal,
            "transcribe-local" => AsrProviderType::TranscribeLocal,
            _ => AsrProviderType::Volcengine,
        }
    }
}

impl From<&crate::asr::AppSettings> for AsrConfig {
    fn from(settings: &crate::asr::AppSettings) -> Self {
        let use_dictionary = dictionary_enabled(settings);
        let provider_type = AsrProviderType::for_service(&settings.asr_provider_type, settings);
        let volc = super::volcengine_stream::VolcengineConfig::from_settings(
            settings,
            dictionary_words(&settings.dictionary_text, use_dictionary),
        );
        let mut config = Self {
            provider_type,
            ws_url: volc.ws_url,
            volc_api_key_auth: volc.api_key_auth,
            app_key: volc.app_key,
            access_key: volc.access_key,
            resource_id: volc.resource_id,
            google_api_key: settings.google_stt_api_key.clone(),
            google_project_id: settings.google_stt_project_id.clone(),
            google_language_code: settings.google_stt_language_code.clone(),
            google_location: settings.google_stt_location.clone(),
            google_endpointing: settings.google_stt_endpointing.clone(),
            google_phrase_boost: settings.google_stt_phrase_boost,
            funasr_api_key: settings.funasr_api_key.clone(),
            funasr_model: settings.funasr_model.clone(),
            funasr_ws_url: settings.funasr_ws_url.clone(),
            funasr_language: settings.funasr_language.clone(),
            qwen_api_key: settings.qwen_asr_api_key.clone(),
            qwen_recognition_mode: QwenRecognitionMode::from_str(
                &settings.qwen_asr_recognition_mode,
            ),
            qwen_model: settings.qwen_asr_model.clone(),
            qwen_batch_model: settings.qwen_asr_batch_model.clone(),
            qwen_ws_url: settings.qwen_asr_ws_url.clone(),
            qwen_workspace_id: settings.qwen_asr_workspace_id.clone(),
            qwen_language: settings.qwen_asr_language.clone(),
            qwen_post_recording_refine: settings.qwen_asr_post_recording_refine,
            qwen_vocabulary_id: if use_dictionary {
                settings.qwen_asr_vocabulary_id.clone()
            } else {
                String::new()
            },
            qwen_hotword_weight: settings.qwen_asr_hotword_weight,
            qwen_semantic_punctuation_enabled: settings.qwen_asr_semantic_punctuation_enabled,
            qwen_native_polish: settings.qwen_asr_native_polish,
            qwen_pickup_scene: settings.qwen_asr_pickup_scene,
            qwen_max_sentence_silence_ms: settings.qwen_asr_max_sentence_silence_ms,
            qwen_heartbeat: settings.qwen_asr_heartbeat,
            gemini_api_key: settings.gemini_api_key.clone(),
            gemini_model: settings.gemini_model.clone(),
            gemini_live_model: settings.gemini_live_model.clone(),
            gemini_language: settings.gemini_language.clone(),
            gemini_post_recording_refine: PostRecordingBatchRefineMode::from_str(
                &settings.gemini_post_recording_refine,
            ),
            cohere_api_key: settings.cohere_api_key.clone(),
            cohere_model: settings.cohere_model.clone(),
            cohere_language: settings.cohere_language.clone(),
            openai_asr_api_key: settings.openai_asr_api_key.clone(),
            openai_asr_model: settings.openai_asr_model.clone(),
            openai_asr_refine_model: settings.openai_asr_refine_model.clone(),
            openai_asr_delay: settings.openai_asr_delay.clone(),
            openai_asr_base_url: settings.openai_asr_base_url.clone(),
            openai_asr_language: settings.openai_asr_language.clone(),
            openai_asr_prompt: settings.openai_asr_prompt.clone(),
            openai_asr_mode: settings.openai_asr_mode.clone(),
            openai_asr_post_recording_refine: PostRecordingBatchRefineMode::from_str(
                &settings.openai_asr_post_recording_refine,
            ),
            elevenlabs_api_key: settings.elevenlabs_api_key.clone(),
            elevenlabs_recognition_mode: ElevenLabsRecognitionMode::from_str(
                &settings.elevenlabs_recognition_mode,
            ),
            elevenlabs_post_recording_refine: PostRecordingBatchRefineMode::from_str(
                &settings.elevenlabs_post_recording_refine,
            ),
            elevenlabs_realtime_model: settings.elevenlabs_realtime_model.clone(),
            elevenlabs_batch_model: settings.elevenlabs_batch_model.clone(),
            elevenlabs_language: settings.elevenlabs_language.clone(),
            elevenlabs_enable_keyterms: use_dictionary,
            assemblyai_api_key: settings.assemblyai_api_key.clone(),
            assemblyai_region: settings.assemblyai_region.clone(),
            assemblyai_model: settings.assemblyai_model.clone(),
            assemblyai_language: settings.assemblyai_language.clone(),
            assemblyai_preview: settings.assemblyai_preview,
            deepgram_api_key: settings.deepgram_api_key.clone(),
            deepgram_model: settings.deepgram_model.clone(),
            deepgram_language: settings.deepgram_language.clone(),
            deepgram_language_hints: settings.deepgram_language_hints.clone(),
            soniox_api_key: settings.soniox_api_key.clone(),
            soniox_model: settings.soniox_model.clone(),
            soniox_language: settings.soniox_language.clone(),
            soniox_max_endpoint_delay_ms: settings.soniox_max_endpoint_delay_ms,
            stepaudio_api_key: settings.stepaudio_api_key.clone(),
            stepaudio_model: settings.stepaudio_model.clone(),
            stepaudio_base_url: settings.stepaudio_base_url.clone(),
            stepaudio_language: settings.stepaudio_language.clone(),
            deepseek_api_key: settings.speech_key("asr:deepseek").into(),
            baidu_api_key: settings.baidu_api_key.trim().to_owned(),
            tencent_asr_app_id: settings.tencent_asr_app_id.trim().to_owned(),
            tencent_asr_secret_id: settings.tencent_asr_secret_id.trim().to_owned(),
            tencent_asr_secret_key: settings.tencent_asr_secret_key.trim().to_owned(),
            tencent_asr_model: settings.tencent_asr_model.trim().to_owned(),
            mimo_api_key: settings.mimo_api_key.clone(),
            mimo_model: settings.mimo_model.clone(),
            mimo_base_url: settings.mimo_base_url.clone(),
            mimo_language: settings.mimo_language.clone(),
            tinyasr_language: settings.tinyasr_language.clone(),
            x_asr_threads: settings.x_asr_threads,
            x_asr_paths: settings.x_asr_paths,
            x_asr_hotword_score: settings.x_asr_hotword_score,
            qwen_mlx_refresh_ms: settings.qwen_mlx_refresh_ms,
            qwen_mlx_rollback_tokens: settings.qwen_mlx_rollback_tokens,
            qwen_mlx_matched_only: settings.qwen_mlx_matched_only,
            qwen_local_model: settings.qwen_local_model.clone(),
            qwen_local_language: settings.qwen_local_language.clone(),
            qwen_local_use_dictionary: use_dictionary,
            transcribe_local_model: settings.transcribe_local_model.clone(),
            transcribe_local_language: settings.transcribe_local_language.clone(),
            transcribe_local_use_dictionary: use_dictionary,
            coli_command_path: settings.coli_command_path.clone(),
            coli_sensevoice_model_path: settings.coli_sensevoice_model_path.clone(),
            coli_language: settings.coli_language.clone(),
            coli_use_vad: settings.coli_use_vad,
            coli_asr_interval_ms: settings.coli_asr_interval_ms,
            coli_final_refinement_mode: crate::asr::ColiRefinementMode::from_str(
                &settings.coli_final_refinement_mode,
            ),
            coli_realtime: settings.coli_realtime,
            chunk_ms: 100,
            enable_nonstream: volc.enable_nonstream,
            volcengine_extended_hotwords: volc.extended_hotwords,
            // Utterances say which sentences are definite, which the HUD shows
            // as confirmed while the rest may still change.
            show_utterances: volc.show_utterances,
            enable_accelerate_text: volc.enable_accelerate_text,
            accelerate_score: volc.accelerate_score,
            enable_itn: volc.enable_itn,
            enable_punc: volc.enable_punc,
            model_name: volc.model_name,
            end_window_size: volc.end_window_size,
            force_to_speech_time: volc.force_to_speech_time,
            enable_ddc: volc.enable_ddc,
            hotwords: volc.hotwords,
            enable_context: settings.enable_asr_context,
            enable_diagnostics: settings.enable_diagnostics,
        };
        config.normalize_provider_settings();
        config
    }
}

impl AsrConfig {
    /// A history retry already has a complete file. Select the final model
    /// before validation so an unused realtime model cannot block the retry.
    pub fn into_history_retry(mut self) -> Self {
        use super::refinement::PostRecordingRefineProvider as Refine;
        match Refine::from_config(&self) {
            Some(Refine::Qwen) => self.qwen_recognition_mode = QwenRecognitionMode::Batch,
            Some(Refine::ElevenLabs) => {
                self.elevenlabs_recognition_mode = ElevenLabsRecognitionMode::Batch
            }
            Some(Refine::Gemini) => self.provider_type = AsrProviderType::Gemini,
            Some(Refine::OpenAI) => {
                self = self.openai_refinement_config();
                self.openai_asr_mode = "batch".into();
            }
            // Coli handles files directly. Native two-pass ASR uses one connection.
            Some(Refine::Coli) | None => return self,
        }
        self.normalize_provider_settings();
        self
    }

    fn normalize_provider_settings(&mut self) {
        if self.provider_type == AsrProviderType::Qwen
            && self.qwen_recognition_mode == QwenRecognitionMode::Batch
        {
            self.qwen_post_recording_refine = false;
        }

        if self.provider_type == AsrProviderType::ElevenLabs
            && self.elevenlabs_recognition_mode == ElevenLabsRecognitionMode::Batch
        {
            self.elevenlabs_post_recording_refine = PostRecordingBatchRefineMode::Off;
        }

        if self.provider_type == AsrProviderType::OpenAI && self.openai_asr_mode == "batch" {
            self.openai_asr_post_recording_refine = PostRecordingBatchRefineMode::Off;
        }
    }

    pub fn capabilities(&self) -> AsrProviderCapabilities {
        match self.provider_type {
            AsrProviderType::Volcengine => AsrProviderCapabilities {
                supports_realtime: true,
                supports_realtime_with_final_pass: true,
                supports_batch: false,
                supports_post_recording_batch_refine: false,
            },
            AsrProviderType::Google => AsrProviderCapabilities {
                supports_realtime: true,
                supports_realtime_with_final_pass: false,
                supports_batch: false,
                supports_post_recording_batch_refine: false,
            },
            AsrProviderType::FunAsr => AsrProviderCapabilities {
                supports_realtime: true,
                supports_realtime_with_final_pass: false,
                supports_batch: false,
                supports_post_recording_batch_refine: false,
            },
            AsrProviderType::Qwen => AsrProviderCapabilities {
                supports_realtime: true,
                supports_realtime_with_final_pass: true,
                supports_batch: true,
                supports_post_recording_batch_refine: true,
            },
            AsrProviderType::Gemini => AsrProviderCapabilities {
                supports_realtime: false,
                supports_realtime_with_final_pass: false,
                supports_batch: true,
                supports_post_recording_batch_refine: false,
            },
            AsrProviderType::GeminiLive => AsrProviderCapabilities {
                supports_realtime: true,
                supports_realtime_with_final_pass: true,
                supports_batch: true,
                supports_post_recording_batch_refine: true,
            },
            AsrProviderType::Cohere => AsrProviderCapabilities {
                supports_realtime: false,
                supports_realtime_with_final_pass: false,
                supports_batch: true,
                supports_post_recording_batch_refine: false,
            },
            AsrProviderType::OpenAI => AsrProviderCapabilities {
                supports_realtime: true,
                supports_realtime_with_final_pass: true,
                supports_batch: true,
                supports_post_recording_batch_refine: true,
            },
            AsrProviderType::ElevenLabs => AsrProviderCapabilities {
                supports_realtime: true,
                supports_realtime_with_final_pass: true,
                supports_batch: true,
                supports_post_recording_batch_refine: true,
            },
            AsrProviderType::TinyAsr
            | AsrProviderType::XAsr
            | AsrProviderType::QwenMlx
            | AsrProviderType::AssemblyAi
            | AsrProviderType::Deepgram
            | AsrProviderType::Soniox
            | AsrProviderType::Baidu
            | AsrProviderType::Tencent => AsrProviderCapabilities {
                supports_realtime: true,
                supports_realtime_with_final_pass: false,
                supports_batch: false,
                supports_post_recording_batch_refine: false,
            },
            AsrProviderType::StepAudio => AsrProviderCapabilities {
                supports_realtime: false,
                supports_realtime_with_final_pass: false,
                supports_batch: true,
                supports_post_recording_batch_refine: false,
            },
            AsrProviderType::DeepSeek => AsrProviderCapabilities {
                supports_realtime: false,
                supports_realtime_with_final_pass: false,
                supports_batch: true,
                supports_post_recording_batch_refine: false,
            },
            AsrProviderType::Mimo => AsrProviderCapabilities {
                supports_realtime: false,
                supports_realtime_with_final_pass: false,
                supports_batch: true,
                supports_post_recording_batch_refine: false,
            },
            AsrProviderType::Coli => AsrProviderCapabilities {
                supports_realtime: true,
                supports_realtime_with_final_pass: true,
                supports_batch: true,
                supports_post_recording_batch_refine: false,
            },
            // The `qwen-asr` CLI emits only a final line, so realtime is not
            // reachable through this transport.
            AsrProviderType::QwenLocal | AsrProviderType::TranscribeLocal => {
                AsrProviderCapabilities {
                    supports_realtime: false,
                    supports_realtime_with_final_pass: false,
                    supports_batch: true,
                    supports_post_recording_batch_refine: false,
                }
            }
        }
    }

    pub fn pipeline_mode(&self) -> AsrPipelineMode {
        match self.provider_type {
            AsrProviderType::Volcengine => {
                AsrPipelineMode::volcengine(&self.ws_url, self.enable_nonstream)
            }
            AsrProviderType::Google => AsrPipelineMode::Realtime,
            AsrProviderType::FunAsr => AsrPipelineMode::Realtime,
            AsrProviderType::Qwen if self.qwen_recognition_mode == QwenRecognitionMode::Batch => {
                AsrPipelineMode::Batch
            }
            AsrProviderType::Qwen if self.qwen_post_recording_refine => {
                AsrPipelineMode::RealtimeWithFinalPass
            }
            AsrProviderType::Qwen => AsrPipelineMode::Realtime,
            AsrProviderType::Gemini => AsrPipelineMode::Batch,
            AsrProviderType::GeminiLive
                if self.gemini_post_recording_refine
                    == PostRecordingBatchRefineMode::BatchRefine =>
            {
                AsrPipelineMode::RealtimeWithFinalPass
            }
            AsrProviderType::GeminiLive => AsrPipelineMode::Realtime,
            AsrProviderType::Cohere => AsrPipelineMode::Batch,
            AsrProviderType::OpenAI if self.openai_asr_mode == "realtime" => {
                if self.openai_asr_post_recording_refine
                    == PostRecordingBatchRefineMode::BatchRefine
                {
                    AsrPipelineMode::RealtimeWithFinalPass
                } else {
                    AsrPipelineMode::Realtime
                }
            }
            AsrProviderType::OpenAI => AsrPipelineMode::Batch,
            AsrProviderType::ElevenLabs
                if self.elevenlabs_recognition_mode == ElevenLabsRecognitionMode::Batch =>
            {
                AsrPipelineMode::Batch
            }
            AsrProviderType::ElevenLabs
                if self.elevenlabs_post_recording_refine
                    == PostRecordingBatchRefineMode::BatchRefine =>
            {
                AsrPipelineMode::RealtimeWithFinalPass
            }
            AsrProviderType::ElevenLabs => AsrPipelineMode::Realtime,
            AsrProviderType::TinyAsr
            | AsrProviderType::XAsr
            | AsrProviderType::QwenMlx
            | AsrProviderType::AssemblyAi
            | AsrProviderType::Deepgram
            | AsrProviderType::Soniox
            | AsrProviderType::Baidu
            | AsrProviderType::Tencent => AsrPipelineMode::Realtime,
            AsrProviderType::StepAudio => AsrPipelineMode::Batch,
            AsrProviderType::Mimo => AsrPipelineMode::Batch,
            AsrProviderType::DeepSeek => AsrPipelineMode::Batch,
            AsrProviderType::QwenLocal | AsrProviderType::TranscribeLocal => AsrPipelineMode::Batch,
            AsrProviderType::Coli if !self.coli_realtime => AsrPipelineMode::Batch,
            AsrProviderType::Coli
                if self.coli_final_refinement_mode != crate::asr::ColiRefinementMode::Off =>
            {
                AsrPipelineMode::RealtimeWithFinalPass
            }
            AsrProviderType::Coli => AsrPipelineMode::Realtime,
        }
    }

    pub fn max_recording_minutes_limit(&self) -> Option<u32> {
        match (self.provider_type, self.pipeline_mode()) {
            (AsrProviderType::Qwen, AsrPipelineMode::Batch)
            | (AsrProviderType::Qwen, AsrPipelineMode::RealtimeWithFinalPass) => Some(5),
            (AsrProviderType::AssemblyAi, _) => {
                super::models::max_recording_minutes("assemblyai", &self.assemblyai_model)
            }
            (AsrProviderType::StepAudio, AsrPipelineMode::Batch) => Some(30),
            (AsrProviderType::DeepSeek, AsrPipelineMode::Batch) => Some(2),
            (AsrProviderType::GeminiLive, _) => {
                super::models::max_recording_minutes("gemini-live", &self.gemini_live_model)
            }
            (AsrProviderType::Tencent, _) => {
                super::models::max_recording_minutes("tencent", &self.tencent_asr_model)
            }
            _ => None,
        }
    }

    /// Leave enough time for capture to stop at a hard service deadline.
    pub fn recording_timeout_seconds(&self, minutes: u32, elapsed: u64) -> u64 {
        let seconds = u64::from(minutes) * 60;
        if matches!(
            self.provider_type,
            AsrProviderType::DeepSeek | AsrProviderType::Tencent | AsrProviderType::AssemblyAi
        ) && self.max_recording_minutes_limit() == Some(minutes)
        {
            seconds.saturating_sub(2 + elapsed).max(1)
        } else {
            seconds
        }
    }

    pub fn post_recording_batch_refine_enabled(&self) -> bool {
        self.capabilities().supports_post_recording_batch_refine
            && self.pipeline_mode() == AsrPipelineMode::RealtimeWithFinalPass
    }

    /// Returns true when the provider does not support streaming and requires
    /// the complete audio file before recognition can start.
    pub fn is_batch(&self) -> bool {
        self.pipeline_mode().is_batch()
    }

    fn valid_languages(&self) -> bool {
        use super::models::{LANGUAGES, deepgram_uses_hints, language_hints};
        let (raw, supported) = match self.provider_type {
            AsrProviderType::Deepgram => {
                let languages = LANGUAGES.deepgram(&self.deepgram_model);
                if !languages
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case(self.deepgram_language.trim()))
                {
                    return false;
                }
                if !deepgram_uses_hints(&self.deepgram_model, &self.deepgram_language) {
                    return true;
                }
                (&self.deepgram_language_hints, &LANGUAGES.nova3_hints)
            }
            AsrProviderType::Soniox => (&self.soniox_language, &LANGUAGES.soniox),
            _ => return true,
        };
        language_hints(raw, supported)
            .iter()
            .all(|code| supported.iter().any(|s| s == code))
    }

    /// Validate required fields and the selected model, retaining separate diagnostics
    /// and user-facing explanations. Neither includes credential values.
    pub fn validate_for_recognition(
        &self,
        phase: super::AsrPhase,
    ) -> Result<(), super::AsrFailure> {
        if self.provider_type == AsrProviderType::XAsr
            && let Err(field) = super::x_asr::validate_options(
                self.x_asr_threads,
                self.x_asr_paths,
                self.x_asr_hotword_score,
            )
        {
            let mut failure = super::AsrFailure::configuration(self.provider_type, phase, field);
            failure.display_message = format!("请检查 X-ASR 的{field}设置。");
            return Err(failure);
        }
        if self.provider_type == AsrProviderType::TinyAsr
            && let Err(error) = super::tiny_asr::check_ready(&self.tinyasr_language)
        {
            let mut failure =
                super::AsrFailure::configuration(self.provider_type, phase, error.clone());
            failure.display_message = super::tiny_asr::message(&error).into();
            return Err(failure);
        }
        if self.provider_type == AsrProviderType::XAsr
            && let Err(error) = super::x_asr::check_ready()
        {
            let mut failure =
                super::AsrFailure::configuration(self.provider_type, phase, error.clone());
            failure.display_message = super::x_asr::message(&error);
            return Err(failure);
        }
        if self.provider_type == AsrProviderType::QwenMlx && !super::qwen_mlx::ready() {
            return Err(super::AsrFailure::configuration(
                self.provider_type,
                phase,
                super::qwen_mlx::UNAVAILABLE,
            ));
        }
        if self.provider_type == AsrProviderType::QwenLocal {
            let ready = super::managed_models::ManagedModels::global()
                .and_then(|m| m.check_ready(&self.qwen_local_model));
            if let Err(error) = ready {
                let message = super::managed_models::recognition_error_message(&error);
                let mut failure =
                    super::AsrFailure::configuration(self.provider_type, phase, error);
                failure.display_message = message;
                return Err(failure);
            }
        }
        if self.provider_type == AsrProviderType::TranscribeLocal {
            let ready = super::transcribe_models::TranscribeModels::global()
                .and_then(|m| m.check_ready(&self.transcribe_local_model));
            if let Err(error) = ready {
                let message = super::transcribe_models::recognition_error_message(&error);
                let mut failure =
                    super::AsrFailure::configuration(self.provider_type, phase, error);
                failure.display_message = message;
                return Err(failure);
            }
        }
        let missing = self.missing_configuration_fields();
        if !missing.is_empty() {
            let fields = missing
                .iter()
                .map(|(field, _)| *field)
                .collect::<Vec<_>>()
                .join(", ");
            let labels = missing
                .iter()
                .map(|(_, label)| *label)
                .collect::<Vec<_>>()
                .join("、");
            let mut failure = super::AsrFailure::configuration(
                self.provider_type,
                phase,
                format!("Missing or unavailable ASR configuration fields: {fields}"),
            );
            failure.display_message = format!(
                "{} 配置不完整，请检查{}。",
                self.provider_type.display_name(),
                labels
            );
            return Err(failure);
        }
        if !self.valid_languages() {
            let mut failure = super::AsrFailure::configuration(
                self.provider_type,
                phase,
                "unsupported ASR language or hint",
            );
            failure.display_message = format!(
                "{} 的语言或语言提示与当前模型不匹配，请在语音识别设置中重新选择。",
                self.provider_type.display_name()
            );
            return Err(failure);
        }
        if self.provider_type == AsrProviderType::Tencent
            && !self
                .tencent_asr_app_id
                .bytes()
                .all(|byte| byte.is_ascii_digit())
        {
            let mut failure = super::AsrFailure::configuration(
                self.provider_type,
                phase,
                "Tencent Cloud ASR App ID must be numeric",
            );
            failure.display_message =
                "腾讯云语音识别的 App ID 应为数字，请核对账号中心的 App ID。".into();
            return Err(failure);
        }
        self.validate_model_selection_details().map_err(|error| {
            let mut failure = super::AsrFailure::configuration(
                self.provider_type,
                phase,
                error.technical_message,
            );
            failure.display_message = format!(
                "{} 配置无效：{}",
                self.provider_type.display_name(),
                error.display_message
            );
            failure
        })
    }

    /// Check required fields and language options. Model validation is separate.
    pub fn is_valid(&self) -> bool {
        self.missing_configuration_fields().is_empty() && self.valid_languages()
    }

    /// Returns field names for logs and labels for UI, never the configured values.
    fn missing_configuration_fields(&self) -> Vec<(&'static str, &'static str)> {
        use AsrProviderType::*;
        let mut missing = Vec::new();
        let mut require = |field, label, value: &str| {
            if value.trim().is_empty() {
                missing.push((field, label));
            }
        };
        match self.provider_type {
            Volcengine => {
                if self.volc_api_key_auth {
                    require("api_key", "API Key", &self.access_key);
                } else {
                    require("app_key", "App ID", &self.app_key);
                    require("access_key", "Access Token", &self.access_key);
                }
                require("resource_id", "资源 ID", &self.resource_id);
            }
            Google => {
                require("google_project_id", "项目 ID", &self.google_project_id);
                require("google_api_key", "服务账号密钥", &self.google_api_key);
            }
            FunAsr => {
                require("funasr_api_key", "API Key", &self.funasr_api_key);
                require("funasr_model", "识别模型", &self.funasr_model);
                require("funasr_ws_url", "服务地址", &self.funasr_ws_url);
            }
            Qwen => {
                require("qwen_api_key", "API Key", &self.qwen_api_key);
                require("qwen_ws_url", "服务地址", &self.qwen_ws_url);
                if !self.is_batch() {
                    require("qwen_model", "实时模型", &self.qwen_model);
                }
                if self.is_batch() || self.post_recording_batch_refine_enabled() {
                    require("qwen_batch_model", "批量识别模型", &self.qwen_batch_model);
                }
            }
            Gemini | GeminiLive => {
                require("gemini_api_key", "API Key", &self.gemini_api_key);
                if self.provider_type == Gemini {
                    require("gemini_model", "识别模型", &self.gemini_model);
                } else {
                    require("gemini_live_model", "实时模型", &self.gemini_live_model);
                    if self.post_recording_batch_refine_enabled() {
                        require("gemini_model", "精修模型", &self.gemini_model);
                    }
                }
            }
            Cohere => {
                require("cohere_api_key", "API Key", &self.cohere_api_key);
                require("cohere_model", "识别模型", &self.cohere_model);
                require("cohere_language", "识别语言", &self.cohere_language);
            }
            OpenAI => {
                require("openai_asr_api_key", "API Key", &self.openai_asr_api_key);
                require("openai_asr_model", "识别模型", &self.openai_asr_model);
                require("openai_asr_base_url", "服务地址", &self.openai_asr_base_url);
                if self.post_recording_batch_refine_enabled() {
                    require(
                        "openai_asr_refine_model",
                        "精修模型",
                        &self.openai_asr_refine_model,
                    );
                }
            }
            ElevenLabs => {
                require("elevenlabs_api_key", "API Key", &self.elevenlabs_api_key);
                if !self.is_batch() {
                    require(
                        "elevenlabs_realtime_model",
                        "实时模型",
                        &self.elevenlabs_realtime_model,
                    );
                }
                if self.is_batch() || self.post_recording_batch_refine_enabled() {
                    require(
                        "elevenlabs_batch_model",
                        "批量识别模型",
                        &self.elevenlabs_batch_model,
                    );
                }
            }
            AssemblyAi => require("assemblyai_api_key", "API Key", &self.assemblyai_api_key),
            Deepgram => {
                require("deepgram_api_key", "API Key", &self.deepgram_api_key);
                require("deepgram_language", "识别语言", &self.deepgram_language);
            }
            Soniox => {
                require("soniox_api_key", "API Key", &self.soniox_api_key);
            }
            StepAudio => {
                require("stepaudio_api_key", "API Key", &self.stepaudio_api_key);
                require("stepaudio_model", "识别模型", &self.stepaudio_model);
                require("stepaudio_base_url", "服务地址", &self.stepaudio_base_url);
            }
            DeepSeek => require("deepseek_api_key", "API Key", &self.deepseek_api_key),
            Baidu => require("baidu_api_key", "API Key", &self.baidu_api_key),
            Tencent => {
                require("tencent_asr_app_id", "App ID", &self.tencent_asr_app_id);
                require(
                    "tencent_asr_secret_id",
                    "Secret ID",
                    &self.tencent_asr_secret_id,
                );
                require(
                    "tencent_asr_secret_key",
                    "Secret Key",
                    &self.tencent_asr_secret_key,
                );
            }
            Mimo => {
                require("mimo_api_key", "API Key", &self.mimo_api_key);
                require("mimo_model", "识别模型", &self.mimo_model);
                require("mimo_base_url", "服务地址", &self.mimo_base_url);
            }
            TinyAsr | XAsr | QwenMlx => {}
            QwenLocal => {
                require("qwen_local_model", "本地模型", &self.qwen_local_model);
            }
            TranscribeLocal => {
                require(
                    "transcribe_local_model",
                    "本地模型",
                    &self.transcribe_local_model,
                );
            }
            Coli => {
                if crate::asr::resolve_coli_command(&self.coli_command_path).is_none() {
                    missing.push(("coli_command_path", "本地识别程序路径"));
                }
            }
        }
        missing
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn dictionary_switch_isolates_providers_and_clears_all_bias_channels() {
        use crate::asr::AppSettings;
        let mut settings = AppSettings::default();
        settings.dictionary_text = " VoiceX \nVoiceX\n\n反力".into();
        settings.qwen_asr_vocabulary_id = "qwen-vocabulary".into();
        for provider in super::DICTIONARY_POLICIES.keys() {
            settings.asr_provider_type = provider.clone();
            settings
                .asr_dictionary_enabled
                .insert(provider.clone(), false);
            let disabled = super::AsrConfig::from(&settings);
            assert!(disabled.hotwords.is_empty(), "{provider}");
            assert!(disabled.qwen_vocabulary_id.is_empty(), "{provider}");
            settings
                .asr_dictionary_enabled
                .insert(provider.clone(), true);
            let enabled = super::AsrConfig::from(&settings);
            if super::DICTIONARY_POLICIES[provider].channel == "unsupported" {
                assert!(enabled.hotwords.is_empty(), "{provider}");
            } else {
                assert_eq!(enabled.hotwords, ["VoiceX", "反力"], "{provider}");
                assert_eq!(enabled.qwen_vocabulary_id, "qwen-vocabulary");
            }
        }
        // Gemini's two modes share one preference.
        settings.asr_dictionary_enabled.clear();
        settings.asr_provider_type = "gemini".into();
        for mode in ["batch", "realtime"] {
            settings.gemini_recognition_mode = mode.into();
            assert!(super::AsrConfig::from(&settings).hotwords.is_empty());
            settings
                .asr_dictionary_enabled
                .insert("gemini".into(), true);
            assert_eq!(super::AsrConfig::from(&settings).hotwords.len(), 2);
            settings.asr_dictionary_enabled.clear();
        }
        settings.asr_provider_type = "soniox".into();
        settings
            .asr_dictionary_enabled
            .insert("gemini".into(), false);
        assert_eq!(super::AsrConfig::from(&settings).hotwords.len(), 2);
        assert_eq!(settings.dictionary_text, " VoiceX \nVoiceX\n\n反力");
    }

    #[test]
    fn dictionary_switch_preserves_legacy_preferences_and_roundtrips() {
        use crate::asr::AppSettings;
        let mut settings: AppSettings = serde_json::from_value(serde_json::json!({
            "dictionaryText": "VoiceX",
            "qwenLocalUseDictionary": false,
            "elevenlabsEnableKeyterms": false
        }))
        .unwrap();
        for provider in ["qwen-local", "elevenlabs"] {
            settings.asr_provider_type = provider.into();
            assert!(super::AsrConfig::from(&settings).hotwords.is_empty());
            settings
                .asr_dictionary_enabled
                .insert(provider.into(), true);
            let config = super::AsrConfig::from(&settings);
            assert_eq!(config.hotwords, ["VoiceX"]);
            assert!(config.qwen_local_use_dictionary);
            assert!(config.elevenlabs_enable_keyterms);
        }
        let restored: AppSettings =
            serde_json::from_value(serde_json::to_value(&settings).unwrap()).unwrap();
        assert_eq!(
            restored.asr_dictionary_enabled,
            settings.asr_dictionary_enabled
        );
    }

    #[test]
    fn validation_names_missing_fields_without_exposing_values() {
        let mut config = super::AsrConfig::default();
        config.provider_type = super::AsrProviderType::Qwen;
        config.qwen_api_key = "private-test-key".into();
        config.qwen_recognition_mode = super::QwenRecognitionMode::Batch;
        config.qwen_batch_model = " ".into();
        let error = config
            .validate_for_recognition(crate::asr::AsrPhase::Finalizing)
            .unwrap_err();
        assert_eq!(error.kind, crate::asr::AsrFailureKind::Config);
        assert!(error.technical_message.contains("qwen_batch_model"));
        assert!(error.display_message.contains("批量识别模型"));
        assert!(!error.technical_message.contains("private-test-key"));
        assert!(!error.display_message.contains("private-test-key"));
        assert!(!config.is_valid());
    }

    #[test]
    fn model_validation_preserves_model_and_mode_in_user_message() {
        let mut config = super::AsrConfig::default();
        config.provider_type = super::AsrProviderType::Qwen;
        config.qwen_api_key = "private-test-key".into();
        config.qwen_recognition_mode = super::QwenRecognitionMode::Batch;
        config.qwen_batch_model = "qwen3-asr-flash-realtime".into();
        let error = config
            .validate_for_recognition(crate::asr::AsrPhase::Finalizing)
            .unwrap_err();
        for message in [&error.technical_message, &error.display_message] {
            assert!(message.contains("qwen3-asr-flash-realtime"));
            assert!(message.contains("batch"));
        }
        assert!(!error.retryable);
    }

    use super::{
        AsrConfig, AsrPipelineMode, AsrProviderType, ElevenLabsRecognitionMode,
        PostRecordingBatchRefineMode, QwenRecognitionMode,
    };

    #[test]
    fn history_skips_only_a_separate_realtime_first_pass() {
        use AsrProviderType::*;
        use PostRecordingBatchRefineMode::BatchRefine;
        for provider_type in [Qwen, GeminiLive, OpenAI, ElevenLabs, Volcengine, Soniox] {
            let retry = AsrConfig {
                provider_type,
                qwen_recognition_mode: QwenRecognitionMode::Realtime,
                qwen_post_recording_refine: true,
                gemini_post_recording_refine: BatchRefine,
                openai_asr_mode: "realtime".into(),
                openai_asr_refine_model: "gpt-4o-transcribe".into(),
                openai_asr_post_recording_refine: BatchRefine,
                elevenlabs_recognition_mode: ElevenLabsRecognitionMode::Realtime,
                elevenlabs_post_recording_refine: BatchRefine,
                enable_nonstream: true,
                ..Default::default()
            }
            .into_history_retry();
            let expected = match provider_type {
                Volcengine => AsrPipelineMode::RealtimeWithFinalPass,
                Soniox => AsrPipelineMode::Realtime,
                _ => AsrPipelineMode::Batch,
            };
            assert_eq!(retry.pipeline_mode(), expected, "{provider_type:?}");
            if provider_type == OpenAI {
                assert_eq!(retry.openai_asr_model, "gpt-4o-transcribe");
            }
        }
    }

    #[test]
    fn soniox_pipeline_mode_is_realtime_only() {
        let mut config = AsrConfig::default();
        config.provider_type = AsrProviderType::Soniox;

        assert_eq!(config.pipeline_mode(), AsrPipelineMode::Realtime);
        assert!(!config.capabilities().supports_batch);
        assert!(!config.capabilities().supports_realtime_with_final_pass);
    }

    #[test]
    fn funasr_pipeline_mode_is_realtime_only() {
        let mut config = AsrConfig::default();
        config.provider_type = AsrProviderType::FunAsr;

        assert_eq!(config.pipeline_mode(), AsrPipelineMode::Realtime);
        assert!(!config.capabilities().supports_batch);
        assert!(!config.capabilities().supports_realtime_with_final_pass);
    }

    #[test]
    fn stepaudio_pipeline_mode_is_batch_only() {
        let mut config = AsrConfig::default();
        config.provider_type = AsrProviderType::StepAudio;

        assert_eq!(config.pipeline_mode(), AsrPipelineMode::Batch);
        assert!(config.capabilities().supports_batch);
        assert!(!config.capabilities().supports_realtime);
    }

    #[test]
    fn deepseek_is_batch_only_and_uses_shared_key() {
        let mut settings = crate::asr::AppSettings::default();
        settings.asr_provider_type = "deepseek".into();
        settings.llm_deepseek_api_key = "test-key".into();
        let config = super::AsrConfig::from(&settings);
        assert_eq!(config.provider_type, super::AsrProviderType::DeepSeek);
        assert_eq!(config.deepseek_api_key, "test-key");
        assert!(config.is_valid() && config.is_batch());
        assert!(!config.capabilities().supports_realtime);
        assert!(config.hotwords.is_empty());
    }

    #[test]
    fn mimo_pipeline_mode_is_batch_only() {
        let mut config = AsrConfig::default();
        config.provider_type = AsrProviderType::Mimo;

        assert_eq!(config.pipeline_mode(), AsrPipelineMode::Batch);
        assert!(config.capabilities().supports_batch);
        assert!(!config.capabilities().supports_realtime);
        assert!(!config.capabilities().supports_realtime_with_final_pass);
        assert_eq!(config.max_recording_minutes_limit(), None);
    }

    #[test]
    fn mimo_requires_api_key_model_and_base_url() {
        let mut config = AsrConfig::default();
        config.provider_type = AsrProviderType::Mimo;
        assert!(!config.is_valid());

        config.mimo_api_key = "key".to_string();
        assert!(config.is_valid());
    }

    #[test]
    fn qwen_refine_pipeline_mode_maps_to_realtime_with_final_pass() {
        let mut config = AsrConfig::default();
        config.provider_type = AsrProviderType::Qwen;
        config.qwen_recognition_mode = QwenRecognitionMode::Realtime;
        config.qwen_post_recording_refine = true;

        assert_eq!(
            config.pipeline_mode(),
            AsrPipelineMode::RealtimeWithFinalPass
        );
    }

    #[test]
    fn gemini_modes_and_refinement_map_to_correct_pipeline() {
        let mut settings = crate::asr::AppSettings::default();
        settings.asr_provider_type = "gemini".into();
        settings.gemini_api_key = "test-key".into();
        settings.gemini_model = "gemini-transcribe-1".into();
        let batch = AsrConfig::from(&settings);
        assert_eq!(batch.provider_type, AsrProviderType::Gemini);
        assert_eq!(batch.pipeline_mode(), AsrPipelineMode::Batch);
        settings.gemini_recognition_mode = "realtime".into();
        let live = AsrConfig::from(&settings);
        assert_eq!(live.provider_type, AsrProviderType::GeminiLive);
        assert_eq!(live.pipeline_mode(), AsrPipelineMode::Realtime);
        settings.gemini_post_recording_refine = "batch_refine".into();
        let refined = AsrConfig::from(&settings);
        assert_eq!(
            refined.pipeline_mode(),
            AsrPipelineMode::RealtimeWithFinalPass
        );
        assert!(refined.post_recording_batch_refine_enabled());
        assert!(refined.validate_model_selection().is_ok());
        settings.gemini_model = "gemini-3.1-flash-lite-preview".into();
        assert!(
            AsrConfig::from(&settings)
                .validate_model_selection()
                .is_err()
        );
        settings.gemini_post_recording_refine = "off".into();
        assert!(
            AsrConfig::from(&settings)
                .validate_model_selection()
                .is_ok()
        );
    }

    #[test]
    fn gemini_transcribe_live_uses_its_documented_ten_minute_cap() {
        let mut config = AsrConfig::default();
        config.provider_type = AsrProviderType::GeminiLive;
        assert_eq!(config.max_recording_minutes_limit(), Some(10));
        config.gemini_live_model = "gemini-3.5-transcribe-live".into();
        assert_eq!(config.max_recording_minutes_limit(), Some(10));
        config.gemini_live_model = "gemini-3.1-flash-live-preview".into();
        assert_eq!(config.max_recording_minutes_limit(), None);
        config.gemini_live_model = "my-custom-model".into();
        assert_eq!(config.max_recording_minutes_limit(), None);
    }

    #[test]
    fn elevenlabs_batch_pipeline_mode_maps_to_batch() {
        let mut config = AsrConfig::default();
        config.provider_type = AsrProviderType::ElevenLabs;
        config.elevenlabs_recognition_mode = ElevenLabsRecognitionMode::Batch;
        config.elevenlabs_post_recording_refine = PostRecordingBatchRefineMode::BatchRefine;
        config.normalize_provider_settings();

        assert_eq!(config.pipeline_mode(), AsrPipelineMode::Batch);
        assert_eq!(
            config.elevenlabs_post_recording_refine,
            PostRecordingBatchRefineMode::Off
        );
    }

    #[test]
    fn openai_refine_pipeline_mode_maps_to_realtime_with_final_pass() {
        let mut config = AsrConfig::default();
        config.provider_type = AsrProviderType::OpenAI;
        config.openai_asr_mode = "realtime".to_string();
        config.openai_asr_post_recording_refine = PostRecordingBatchRefineMode::BatchRefine;

        assert_eq!(
            config.pipeline_mode(),
            AsrPipelineMode::RealtimeWithFinalPass
        );
        assert!(config.capabilities().supports_post_recording_batch_refine);
    }

    #[test]
    fn volcengine_native_two_pass_maps_to_realtime_with_final_pass() {
        let mut config = AsrConfig::default();
        config.provider_type = AsrProviderType::Volcengine;
        config.enable_nonstream = true;

        assert_eq!(
            config.pipeline_mode(),
            AsrPipelineMode::RealtimeWithFinalPass
        );
    }
}
