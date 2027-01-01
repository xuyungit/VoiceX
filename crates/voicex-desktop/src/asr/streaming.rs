//! Streaming transport selection shared by microphone and paced file input.
use tokio::sync::mpsc::Receiver;
use tokio_util::sync::CancellationToken;

use super::{
    AsrClient, AsrConfig, AsrError, AsrEvent, AsrProviderType, ColiAsrClient,
    ElevenLabsRealtimeClient, FunAsrRealtimeClient, GeminiLiveClient, GoogleSttClient,
    OpenAIRealtimeClient, QwenRealtimeClient, SonioxClient, baidu_client,
    funasr_client::qwen_uses_inference_protocol, tencent_client,
};

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum StreamClient {
    Volcengine,
    Google,
    FunAsr,
    Qwen,
    QwenInference,
    GeminiLive,
    OpenAI,
    ElevenLabs,
    AssemblyAi,
    Deepgram,
    Soniox,
    Baidu,
    Tencent,
    QwenMlx,
    TinyAsr,
    XAsr,
    Coli,
}

impl StreamClient {
    pub fn select(config: &AsrConfig) -> Option<Self> {
        use AsrProviderType as Provider;
        Some(match config.provider_type {
            // Volcengine's nostream endpoint still takes frames over WebSocket.
            Provider::Volcengine => Self::Volcengine,
            Provider::Google => Self::Google,
            Provider::FunAsr => Self::FunAsr,
            Provider::Qwen | Provider::OpenAI | Provider::ElevenLabs | Provider::Coli
                if config.is_batch() =>
            {
                return None;
            }
            Provider::Qwen if qwen_uses_inference_protocol(&config.qwen_model) => {
                Self::QwenInference
            }
            Provider::Qwen => Self::Qwen,
            Provider::GeminiLive => Self::GeminiLive,
            Provider::OpenAI => Self::OpenAI,
            Provider::ElevenLabs => Self::ElevenLabs,
            Provider::AssemblyAi => Self::AssemblyAi,
            Provider::Deepgram => Self::Deepgram,
            Provider::Soniox => Self::Soniox,
            Provider::Baidu => Self::Baidu,
            Provider::Tencent => Self::Tencent,
            Provider::QwenMlx => Self::QwenMlx,
            Provider::TinyAsr => Self::TinyAsr,
            Provider::XAsr => Self::XAsr,
            Provider::Coli => Self::Coli,
            Provider::Gemini
            | Provider::Cohere
            | Provider::StepAudio
            | Provider::DeepSeek
            | Provider::Mimo
            | Provider::QwenLocal
            | Provider::TranscribeLocal => return None,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn run_with_history(
        self,
        config: AsrConfig,
        sample_rate: u32,
        channels: u16,
        rx: Receiver<Vec<u8>>,
        cancel: CancellationToken,
        history: Vec<String>,
        on_event: impl Fn(AsrEvent) + Send + Sync + 'static,
    ) -> Result<(), AsrError> {
        if !history.is_empty() {
            log::info!(
                "ASR starting session with {} history records as context",
                history.len()
            );
        }

        match self {
            Self::Volcengine => {
                AsrClient::new(config)
                    .stream_session(sample_rate, channels, rx, cancel, history, on_event)
                    .await
            }
            Self::Google => {
                GoogleSttClient::new(config)
                    .stream_session(sample_rate, channels, rx, cancel, history, on_event)
                    .await
            }
            Self::FunAsr => {
                FunAsrRealtimeClient::new(config)
                    .stream_session(sample_rate, channels, rx, cancel, history, on_event)
                    .await
            }
            Self::QwenInference => {
                FunAsrRealtimeClient::new_qwen(config)
                    .stream_session(sample_rate, channels, rx, cancel, history, on_event)
                    .await
            }
            Self::Qwen => {
                if !config.is_valid() {
                    return Err(AsrError::ConnectionFailed(
                        "Invalid Qwen ASR configuration".into(),
                    ));
                }
                QwenRealtimeClient::new(config)
                    .stream_session(sample_rate, channels, rx, cancel, history, on_event)
                    .await
            }
            Self::GeminiLive => {
                GeminiLiveClient::new(config)
                    .stream_session(sample_rate, channels, rx, cancel, history, on_event)
                    .await
            }
            Self::OpenAI => {
                OpenAIRealtimeClient::new(config)
                    .stream_session(sample_rate, channels, rx, cancel, history, on_event)
                    .await
            }
            Self::ElevenLabs => {
                ElevenLabsRealtimeClient::new(config)
                    .stream_session(sample_rate, channels, rx, cancel, history, on_event)
                    .await
            }
            Self::AssemblyAi => {
                super::assemblyai::stream(&config, sample_rate, channels, rx, cancel, on_event)
                    .await
            }
            Self::Deepgram => {
                super::deepgram::stream(&config, sample_rate, channels, rx, cancel, on_event).await
            }
            Self::Soniox => {
                SonioxClient::new(config)
                    .stream_session(sample_rate, channels, rx, cancel, history, on_event)
                    .await
            }
            Self::QwenMlx => {
                super::qwen_mlx::stream(&config, sample_rate, channels, rx, cancel, on_event).await
            }
            Self::TinyAsr => {
                super::tiny_asr::stream(
                    config.tinyasr_language,
                    config.hotwords,
                    sample_rate,
                    channels,
                    rx,
                    cancel,
                    on_event,
                )
                .await
            }
            Self::XAsr => {
                super::x_asr::stream(config, sample_rate, channels, rx, cancel, on_event).await
            }
            Self::Coli => {
                ColiAsrClient::new(config)
                    .stream_session(sample_rate, channels, rx, cancel, history, on_event)
                    .await
            }
            Self::Baidu => {
                baidu_client::stream_session(
                    &config.baidu_api_key,
                    sample_rate,
                    channels,
                    rx,
                    cancel,
                    on_event,
                )
                .await
            }
            Self::Tencent => {
                tencent_client::stream_session(&config, sample_rate, channels, rx, cancel, on_event)
                    .await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr::{ElevenLabsRecognitionMode, QwenRecognitionMode};

    #[test]
    fn transport_depends_on_protocol_and_mode() {
        let mut config = AsrConfig {
            provider_type: AsrProviderType::Volcengine,
            ws_url: "wss://example.invalid/bigmodel_nostream".into(),
            qwen_recognition_mode: QwenRecognitionMode::Realtime,
            qwen_model: "qwen3-asr-flash-realtime".into(),
            ..Default::default()
        };
        assert!(config.is_batch());
        assert_eq!(
            StreamClient::select(&config),
            Some(StreamClient::Volcengine)
        );
        config.provider_type = AsrProviderType::Qwen;
        assert_eq!(StreamClient::select(&config), Some(StreamClient::Qwen));
        config.qwen_model = "qwen-audio-3.0-asr-flash-streaming".into();
        assert_eq!(
            StreamClient::select(&config),
            Some(StreamClient::QwenInference)
        );
        config.qwen_recognition_mode = QwenRecognitionMode::Batch;
        config.elevenlabs_recognition_mode = ElevenLabsRecognitionMode::Batch;
        config.openai_asr_mode = "batch".into();
        config.coli_realtime = false;
        for provider in [
            AsrProviderType::Qwen,
            AsrProviderType::OpenAI,
            AsrProviderType::ElevenLabs,
            AsrProviderType::Coli,
        ] {
            config.provider_type = provider;
            assert_eq!(StreamClient::select(&config), None);
        }
    }
}
