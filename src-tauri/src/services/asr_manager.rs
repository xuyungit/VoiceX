use tokio::sync::mpsc::Receiver;

use crate::asr::{streaming::StreamClient, AsrConfig, AsrEvent, AsrFailure};

#[derive(Clone, Default)]
pub struct AsrManager;

impl AsrManager {
    pub fn new() -> Self {
        Self
    }

    pub(crate) async fn stream_with_config(
        &self,
        config: AsrConfig,
        sample_rate: u32,
        channels: u16,
        rx: Receiver<Vec<u8>>,
        cancel: tokio_util::sync::CancellationToken,
        on_event: impl Fn(AsrEvent) + Send + Sync + 'static,
        on_finished: impl Fn(Option<AsrFailure>) + Send + Sync + 'static,
    ) {
        if let Err(failure) = config.validate_for_recognition(crate::asr::AsrPhase::Connect) {
            failure.log("Streaming ASR configuration validation failed");
            cancel.cancel();
            on_finished(Some(failure));
            return;
        }

        // Hotword diagnostics
        log::info!(
            "ASR corpus config: {} inline hotwords, online_hotwords={}, enable_context={}",
            config.hotwords.len(),
            config.online_hotword_id.is_some(),
            config.enable_context,
        );
        if config.online_hotword_id.is_some() && !config.hotwords.is_empty() {
            log::info!(
                "ASR: both online_hotword_id and inline hotwords are set; \
                 inline hotwords have higher priority per API docs"
            );
        }

        let provider = config.provider_type;
        let result = if let Some(client) = StreamClient::select(&config) {
            log_stream_start(client, &config, sample_rate, channels);
            client
                .run(config, sample_rate, channels, rx, cancel.clone(), on_event)
                .await
        } else {
            log::warn!(
                "{} ASR is in batch mode and should not enter streaming mode",
                provider.display_name()
            );
            Ok(())
        };

        let finish_error = match result {
            Err(err) => {
                let failure = AsrFailure::from_error(provider, &err);
                log::error!(
                    "ASR streaming failed: provider={} phase={} kind={} retryable={} message={}",
                    provider.display_name(),
                    failure.phase.as_str(),
                    failure.kind.as_str(),
                    failure.retryable,
                    failure.technical_message,
                );
                cancel.cancel();
                Some(failure)
            }
            Ok(()) => {
                log::info!("ASR stream completed");
                None
            }
        };

        if !cancel.is_cancelled() || finish_error.is_some() {
            on_finished(finish_error);
        } else {
            log::debug!("ASR stream cancelled; skipping on_finished callback");
        }
    }
}

fn log_stream_start(client: StreamClient, config: &AsrConfig, sample_rate: u32, channels: u16) {
    fn language(value: &str) -> &str {
        if value.trim().is_empty() {
            "auto"
        } else {
            value
        }
    }

    match client {
        StreamClient::Volcengine => {
            log::info!(
                "Starting ASR stream [Volcengine] (ws: {}, {} Hz, {} ch, two_pass={}, end_window_size={:?}, force_to_speech_time={:?})",
                config.ws_url,
                sample_rate,
                channels,
                config.enable_nonstream,
                config.end_window_size,
                config.force_to_speech_time,
            );
        }
        StreamClient::Google => {
            log::info!(
                "Starting ASR stream [Google] ({} Hz, {} ch, lang={})",
                sample_rate,
                channels,
                config.google_language_code,
            );
        }
        StreamClient::FunAsr => {
            log::info!(
                "Starting ASR stream [Fun-ASR] (ws: {}, {} Hz, {} ch, model={}, lang={})",
                config.funasr_ws_url,
                sample_rate,
                channels,
                config.funasr_model,
                language(&config.funasr_language),
            );
        }
        StreamClient::Qwen | StreamClient::QwenInference => {
            log::info!(
                "Starting ASR stream [Qwen] (ws: {}, {} Hz, {} ch, model={}, lang={})",
                config.qwen_ws_url,
                sample_rate,
                channels,
                config.qwen_model,
                language(&config.qwen_language),
            );
            if !config.hotwords.is_empty() && client == StreamClient::Qwen {
                log::info!(
                    "Qwen ASR: sending {} hotwords via corpus.text context biasing",
                    config.hotwords.len()
                );
            }
        }
        StreamClient::GeminiLive => {
            log::info!(
                "Starting ASR stream [Gemini Live] ({} Hz, {} ch, model={})",
                sample_rate,
                channels,
                config.gemini_live_model,
            );
        }
        StreamClient::OpenAI => {
            log::info!(
                "Starting ASR stream [OpenAI Realtime] ({} Hz, {} ch, model={}, lang={})",
                sample_rate,
                channels,
                config.openai_asr_model,
                language(&config.openai_asr_language),
            );
        }
        StreamClient::ElevenLabs => {
            log::info!(
                "Starting ASR stream [ElevenLabs Realtime] ({} Hz, {} ch, model={}, lang={})",
                sample_rate,
                channels,
                config.elevenlabs_realtime_model,
                language(&config.elevenlabs_language),
            );
        }
        StreamClient::Soniox => {
            log::info!(
                "Starting ASR stream [Soniox] ({} Hz, {} ch, model={}, lang={})",
                sample_rate,
                channels,
                config.soniox_model,
                config.soniox_language,
            );
        }
        // Coli logs the resolved executable in the client itself.
        StreamClient::Baidu | StreamClient::Tencent | StreamClient::Coli => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr::AsrProviderType;

    #[tokio::test]
    async fn invalid_configuration_finishes_once_and_closes_audio_receiver() {
        for provider in [
            AsrProviderType::Volcengine,
            AsrProviderType::Qwen,
            AsrProviderType::OpenAI,
            AsrProviderType::Baidu,
        ] {
            let config = AsrConfig {
                provider_type: provider,
                ..AsrConfig::default()
            };
            let (tx, rx) = tokio::sync::mpsc::channel(1);
            let cancel = tokio_util::sync::CancellationToken::new();
            let finished = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let observed = finished.clone();
            AsrManager::new()
                .stream_with_config(
                    config,
                    16_000,
                    1,
                    rx,
                    cancel.clone(),
                    |_| panic!("invalid config must not emit a transcript"),
                    move |failure| observed.lock().unwrap().push(failure.unwrap()),
                )
                .await;
            assert!(cancel.is_cancelled());
            assert!(tx.is_closed());
            let failures = finished.lock().unwrap();
            assert_eq!(failures.len(), 1);
            assert_eq!(failures[0].kind, crate::asr::AsrFailureKind::Config);
            assert!(!failures[0].retryable);
        }
    }
}
