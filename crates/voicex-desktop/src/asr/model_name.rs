//! History labels shared by both desktop hosts.
use super::{AsrConfig, AsrPipelineMode, AsrProviderType, ColiRefinementMode};

pub struct ModelName;
impl ModelName {
    pub fn asr_model_from_config(config: &AsrConfig) -> Option<String> {
        Self::asr_model_for_mode(config, config.pipeline_mode())
    }

    /// Credit a separate refinement only once it supplies the final text.
    /// Volcengine's native two-pass recognition uses one stream throughout.
    pub fn initial_asr_model(config: &AsrConfig) -> Option<String> {
        let mode = match config.pipeline_mode() {
            AsrPipelineMode::RealtimeWithFinalPass
                if config.provider_type != AsrProviderType::Volcengine =>
            {
                AsrPipelineMode::Realtime
            }
            mode => mode,
        };
        Self::asr_model_for_mode(config, mode)
    }

    fn asr_model_for_mode(config: &AsrConfig, mode: AsrPipelineMode) -> Option<String> {
        let snapshot = match config.provider_type {
            AsrProviderType::Google => Some("Google / chirp_3".to_string()),
            AsrProviderType::FunAsr => Self::format_provider_model("Fun-ASR", &config.funasr_model),
            AsrProviderType::Volcengine => Some(mode.volcengine_model().to_string()),
            AsrProviderType::Qwen => match mode {
                AsrPipelineMode::Batch => Self::qwen_batch_model_name(&config.qwen_batch_model),
                AsrPipelineMode::RealtimeWithFinalPass => {
                    Self::qwen_realtime_batch_refine_model_name(
                        &config.qwen_model,
                        &config.qwen_batch_model,
                    )
                }
                AsrPipelineMode::Realtime => {
                    Some(super::models::qwen_history_model(&config.qwen_model))
                }
            },
            AsrProviderType::Gemini => Self::format_provider_model("Gemini", &config.gemini_model),
            AsrProviderType::GeminiLive => {
                if mode == AsrPipelineMode::RealtimeWithFinalPass {
                    Self::gemini_realtime_batch_refine_model_name(
                        &config.gemini_live_model,
                        &config.gemini_model,
                    )
                } else {
                    Self::format_provider_model("Gemini Live", &config.gemini_live_model)
                }
            }
            AsrProviderType::Cohere => Self::format_provider_model("Cohere", &config.cohere_model),
            AsrProviderType::OpenAI => match mode {
                AsrPipelineMode::Realtime => {
                    Self::format_provider_model("OpenAI Realtime", &config.openai_asr_model)
                }
                AsrPipelineMode::RealtimeWithFinalPass => {
                    Self::openai_realtime_batch_refine_model_name(
                        &config.openai_asr_model,
                        &config.openai_asr_refine_model,
                    )
                }
                AsrPipelineMode::Batch => {
                    Self::format_provider_model("OpenAI", &config.openai_asr_model)
                }
            },
            AsrProviderType::ElevenLabs => match mode {
                AsrPipelineMode::Batch => {
                    Self::elevenlabs_batch_model_name(&config.elevenlabs_batch_model)
                }
                AsrPipelineMode::RealtimeWithFinalPass => {
                    Self::elevenlabs_realtime_batch_refine_model_name(
                        &config.elevenlabs_realtime_model,
                        &config.elevenlabs_batch_model,
                    )
                }
                AsrPipelineMode::Realtime => {
                    Self::elevenlabs_realtime_model_name(&config.elevenlabs_realtime_model)
                }
            },
            AsrProviderType::AssemblyAi => Self::format_provider_model(
                "AssemblyAI",
                super::models::model_label("assemblyai", &config.assemblyai_model)
                    .unwrap_or(&config.assemblyai_model),
            ),
            AsrProviderType::Deepgram => {
                Self::format_provider_model("Deepgram", &config.deepgram_model)
            }
            AsrProviderType::Soniox => Self::format_provider_model("Soniox", &config.soniox_model),
            AsrProviderType::StepAudio => {
                Self::format_provider_model("StepAudio", &config.stepaudio_model)
            }
            AsrProviderType::Mimo => Self::format_provider_model("MiMo", &config.mimo_model),
            AsrProviderType::DeepSeek => Some("DeepSeek ASR".to_string()),
            AsrProviderType::Baidu => Self::format_provider_model(
                config.provider_type.display_name(),
                &crate::asr::baidu_client::model(),
            ),
            AsrProviderType::Tencent => Self::format_provider_model(
                config.provider_type.display_name(),
                &config.tencent_asr_model,
            ),
            AsrProviderType::TinyAsr => {
                Self::format_provider_model("Local / TinyASR", &config.tinyasr_language)
            }
            AsrProviderType::XAsr => Some(format!("Local / {}", super::x_asr::LABEL)),
            AsrProviderType::QwenMlx => Some(format!("Local / {}", super::qwen_mlx::MODEL)),
            AsrProviderType::QwenLocal => {
                Self::format_provider_model("Local / Qwen3-ASR", &config.qwen_local_model)
            }
            AsrProviderType::TranscribeLocal => Some(super::models::transcribe_history_model(
                &config.transcribe_local_model,
            )),
            AsrProviderType::Coli => match mode {
                AsrPipelineMode::Batch => Some(format!(
                    "Local / coli / batch / {}",
                    config
                        .coli_final_refinement_mode
                        .cli_model_name()
                        .unwrap_or("sensevoice")
                )),
                AsrPipelineMode::RealtimeWithFinalPass => match config.coli_final_refinement_mode {
                    ColiRefinementMode::SenseVoice => {
                        Some("Local / coli / stream + sensevoice refine".to_string())
                    }
                    ColiRefinementMode::Whisper => {
                        Some("Local / coli / stream + whisper refine".to_string())
                    }
                    ColiRefinementMode::Off => Some("Local / coli / sensevoice-small".to_string()),
                },
                AsrPipelineMode::Realtime => Some("Local / coli / sensevoice-small".to_string()),
            },
        };

        snapshot.and_then(Self::normalize_snapshot)
    }

    pub fn elevenlabs_realtime_model_name(model: &str) -> Option<String> {
        let default = crate::asr::models::default_model("elevenlabsRealtime");
        Some(format!(
            "ElevenLabs / {}",
            Self::normalize_model_or_default(model, &default)
        ))
    }

    pub fn elevenlabs_batch_model_name(model: &str) -> Option<String> {
        let default = crate::asr::models::default_model("elevenlabsBatch");
        Some(format!(
            "ElevenLabs / {}",
            Self::normalize_model_or_default(model, &default)
        ))
    }

    pub fn elevenlabs_realtime_batch_refine_model_name(
        realtime_model: &str,
        batch_model: &str,
    ) -> Option<String> {
        let realtime_default = crate::asr::models::default_model("elevenlabsRealtime");
        let batch_default = crate::asr::models::default_model("elevenlabsBatch");
        Some(format!(
            "ElevenLabs / {} + batch refine({})",
            Self::normalize_model_or_default(realtime_model, &realtime_default),
            Self::normalize_model_or_default(batch_model, &batch_default)
        ))
    }

    pub fn qwen_realtime_batch_refine_model_name(
        realtime_model: &str,
        batch_model: &str,
    ) -> Option<String> {
        Some(crate::asr::models::qwen_batch_history_model(
            Some(&Self::normalize_model_or_default(
                realtime_model,
                "qwen3-asr-flash-realtime",
            )),
            &Self::normalize_model_or_default(
                batch_model,
                &crate::asr::models::default_model("qwenBatch"),
            ),
        ))
    }

    pub fn qwen_batch_model_name(model: &str) -> Option<String> {
        Some(crate::asr::models::qwen_batch_history_model(
            None,
            &Self::normalize_model_or_default(
                model,
                &crate::asr::models::default_model("qwenBatch"),
            ),
        ))
    }

    pub fn openai_realtime_batch_refine_model_name(
        model: &str,
        refine_model: &str,
    ) -> Option<String> {
        let model = Self::normalize_model_or_default(model, "gpt-4o-transcribe");
        Some(format!(
            "OpenAI / {} + batch refine({})",
            model, refine_model
        ))
    }

    pub fn gemini_realtime_batch_refine_model_name(
        model: &str,
        batch_model: &str,
    ) -> Option<String> {
        Some(format!(
            "Gemini / {} + batch refine({})",
            model, batch_model
        ))
    }

    pub fn format_provider_model(provider: &str, model: &str) -> Option<String> {
        let model = model.trim();
        if model.is_empty() {
            Some(provider.to_string())
        } else {
            Some(format!("{} / {}", provider, model))
        }
    }

    fn normalize_model_or_default(model: &str, default_model: &str) -> String {
        let trimmed = model.trim();
        if trimmed.is_empty() {
            default_model.to_string()
        } else {
            trimmed.to_string()
        }
    }

    pub fn normalize_snapshot(value: String) -> Option<String> {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }
}
