//! Separate final passes for microphone dictation and file transcription.
use std::path::Path;

use super::{
    AsrConfig, AsrPipelineMode, AsrProviderType, ColiAsrClient, ElevenLabsTranscriptionClient,
    GeminiTranscriptionClient, OpenAITranscriptionClient, QwenTranscriptionClient,
};
use crate::services::history_service::HistoryService;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PostRecordingRefineProvider {
    Coli,
    ElevenLabs,
    Gemini,
    OpenAI,
    Qwen,
}

impl PostRecordingRefineProvider {
    pub(crate) fn from_config(config: &AsrConfig) -> Option<Self> {
        if config.pipeline_mode() != AsrPipelineMode::RealtimeWithFinalPass {
            return None;
        }
        Self::from_asr_provider(config.provider_type)
    }

    pub(crate) fn from_asr_provider(provider: AsrProviderType) -> Option<Self> {
        match provider {
            AsrProviderType::Coli => Some(Self::Coli),
            AsrProviderType::ElevenLabs => Some(Self::ElevenLabs),
            AsrProviderType::GeminiLive => Some(Self::Gemini),
            AsrProviderType::OpenAI => Some(Self::OpenAI),
            AsrProviderType::Qwen => Some(Self::Qwen),
            _ => None,
        }
    }

    pub(crate) fn as_asr_provider_type(self) -> AsrProviderType {
        match self {
            Self::Coli => AsrProviderType::Coli,
            Self::ElevenLabs => AsrProviderType::ElevenLabs,
            Self::Gemini => AsrProviderType::GeminiLive,
            Self::OpenAI => AsrProviderType::OpenAI,
            Self::Qwen => AsrProviderType::Qwen,
        }
    }

    pub(crate) fn display_name(self) -> &'static str {
        match self {
            Self::Coli => "coli",
            Self::ElevenLabs => "ElevenLabs",
            Self::Gemini => "Gemini",
            Self::OpenAI => "OpenAI",
            Self::Qwen => "Qwen",
        }
    }

    pub(crate) fn log_tag(self) -> &'static str {
        match self {
            Self::Coli => "COLI_REFINE",
            Self::ElevenLabs => "ELEVENLABS_REFINE",
            Self::Gemini => "GEMINI_REFINE",
            Self::OpenAI => "OPENAI_REFINE",
            Self::Qwen => "QWEN_REFINE",
        }
    }

    pub(crate) fn empty_result_message(self) -> String {
        match self {
            Self::Coli => "Local ASR refinement returned empty result".to_string(),
            Self::ElevenLabs => "ElevenLabs batch refine returned empty result".to_string(),
            Self::Gemini => "Gemini batch refine returned empty result".to_string(),
            Self::OpenAI => "OpenAI batch refine returned empty result".to_string(),
            Self::Qwen => "Qwen batch refine returned empty result".to_string(),
        }
    }

    pub(crate) fn target_model_name(self, config: &AsrConfig) -> Option<String> {
        match self {
            Self::Coli => config
                .coli_final_refinement_mode
                .display_name()
                .map(str::to_owned),
            _ => HistoryService::asr_model_from_config(config),
        }
    }

    /// Coli reports its resolved model. Cloud services use the configured pair.
    pub(crate) async fn refine_file(
        self,
        config: AsrConfig,
        path: &Path,
    ) -> Result<(String, Option<String>), String> {
        let refined = match self {
            Self::Coli => {
                return ColiAsrClient::new(config)
                    .refine_file(path)
                    .await
                    .map_err(|err| err.to_string())?
                    .map(|(text, model)| (text, Some(model)))
                    .ok_or_else(|| self.empty_result_message());
            }
            Self::Qwen => {
                QwenTranscriptionClient::new(config)
                    .transcribe_file(path)
                    .await
            }
            Self::ElevenLabs => {
                ElevenLabsTranscriptionClient::new(config)
                    .transcribe_file(path)
                    .await
            }
            Self::Gemini => {
                GeminiTranscriptionClient::new(config)
                    .transcribe_file(path)
                    .await
            }
            Self::OpenAI => {
                OpenAITranscriptionClient::new(config.openai_refinement_config())
                    .transcribe_file(path)
                    .await
            }
        }
        .map_err(|err| err.to_string())?;
        let text = refined.trim();
        if text.is_empty() {
            return Err(self.empty_result_message());
        }
        Ok((text.to_owned(), None))
    }
}
