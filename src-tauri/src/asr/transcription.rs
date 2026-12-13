use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::asr::{
    refinement::PostRecordingRefineProvider, streaming::StreamClient, tencent_client,
};
use crate::asr::{
    AsrConfig, AsrEvent, AsrProviderType, CohereTranscriptionClient, ColiAsrClient,
    ColiRefinementMode, DeepSeekTranscriptionClient, ElevenLabsTranscriptionClient,
    GeminiTranscriptionClient, GoogleSttClient, MimoTranscriptionClient, OpenAITranscriptionClient,
    QwenLocalAsrClient, QwenTranscriptionClient, StepAudioTranscriptionClient,
    TranscribeLocalAsrClient,
};
use crate::services::history_service::HistoryService;

/// 100ms of 16kHz mono i16 = 16000 * 2 * 0.1 = 3200 bytes
const CHUNK_BYTES: usize = 3200;

#[derive(Debug)]
pub struct AsrTranscriptionOutcome {
    pub text: String,
    pub model_name: Option<String>,
}

pub async fn transcribe_audio_path(
    path: &PathBuf,
    config: &mut AsrConfig,
    cancel: CancellationToken,
) -> Result<String, String> {
    transcribe_audio_path_detailed(path, config, cancel)
        .await
        .map(|outcome| outcome.text)
}

pub async fn transcribe_audio_path_detailed(
    path: &PathBuf,
    config: &mut AsrConfig,
    cancel: CancellationToken,
) -> Result<AsrTranscriptionOutcome, String> {
    // A biased select must check cancellation before even polling the file
    // operation. Drop its child token on timeout or task abort as well.
    let child = cancel.child_token();
    let _guard = child.clone().drop_guard();
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err("转录已取消".into()),
        result = transcribe_file(path, config, child) => result,
    }
}

async fn transcribe_file(
    path: &PathBuf,
    config: &mut AsrConfig,
    cancel: CancellationToken,
) -> Result<AsrTranscriptionOutcome, String> {
    config.validate_model_selection()?;
    use AsrProviderType::*;
    // Coli reads a file directly even when microphone input uses its stream.
    // Google first tries sync Recognize and only streams after a failure.
    match config.provider_type {
        Coli => return run_coli_asr(path, config).await,
        Google => return run_google_asr(path, config, cancel).await,
        TranscribeLocal => return run_transcribe_local_asr(path, config, cancel).await,
        _ => {}
    }
    if let Some(client) = StreamClient::select(config) {
        return run_streaming_asr(path, config, client, cancel).await;
    }

    let text = match config.provider_type {
        Qwen => QwenTranscriptionClient::new(config.clone())
            .transcribe_file(path)
            .await
            .map_err(|e| format!("Qwen ASR 失败: {e}"))?,
        QwenLocal => QwenLocalAsrClient::new(config.clone())
            .transcribe_file(path)
            .await
            .map_err(|e| format!("Qwen 本地 ASR 失败: {e}"))?,
        Gemini => GeminiTranscriptionClient::new(config.clone())
            .transcribe_file(path)
            .await
            .map_err(|e| format!("Gemini ASR 失败: {e}"))?,
        Cohere => CohereTranscriptionClient::new(config.clone())
            .transcribe_file(path)
            .await
            .map_err(|e| format!("Cohere ASR 失败: {e}"))?,
        OpenAI => OpenAITranscriptionClient::new(config.clone())
            .transcribe_file(path)
            .await
            .map_err(|e| format!("OpenAI ASR 失败: {e}"))?,
        ElevenLabs => ElevenLabsTranscriptionClient::new(config.clone())
            .transcribe_file(path)
            .await
            .map_err(|e| format!("ElevenLabs ASR 失败: {e}"))?,
        StepAudio => StepAudioTranscriptionClient::new(config.clone())
            .transcribe_file(path)
            .await
            .map_err(|e| format!("StepAudio ASR 失败: {e}"))?,
        Mimo => MimoTranscriptionClient::new(config.clone())
            .transcribe_file(path)
            .await
            .map_err(|e| format!("MiMo ASR 失败: {e}"))?,
        DeepSeek => DeepSeekTranscriptionClient::new(config.deepseek_api_key.clone())
            .transcribe_file(path)
            .await
            .map_err(|e| format!("DeepSeek ASR 失败: {e}"))?,
        _ => unreachable!("streaming or specialized file client already selected"),
    };
    Ok(AsrTranscriptionOutcome {
        text,
        model_name: HistoryService::initial_asr_model(config),
    })
}

async fn run_transcribe_local_asr(
    path: &PathBuf,
    config: &AsrConfig,
    cancel: CancellationToken,
) -> Result<AsrTranscriptionOutcome, String> {
    let client = TranscribeLocalAsrClient::new(config.clone());
    let text = client
        .transcribe_file(path, cancel.clone())
        .await
        .map_err(|e| {
            if cancel.is_cancelled()
                || e.to_string()
                    .contains(crate::asr::transcribe_local_client::CANCELLED_MESSAGE)
            {
                crate::asr::transcribe_local_client::CANCELLED_MESSAGE.to_string()
            } else {
                format!("Transcribe 本地 ASR 失败: {}", e)
            }
        })?;
    Ok(AsrTranscriptionOutcome {
        text,
        model_name: HistoryService::initial_asr_model(config),
    })
}

async fn run_coli_asr(
    path: &PathBuf,
    config: &mut AsrConfig,
) -> Result<AsrTranscriptionOutcome, String> {
    if config.coli_final_refinement_mode == ColiRefinementMode::Off {
        config.coli_final_refinement_mode = ColiRefinementMode::SenseVoice;
    }

    let client = ColiAsrClient::new(config.clone());
    match client.refine_file(path).await {
        Ok(Some((text, model_name))) => Ok(AsrTranscriptionOutcome {
            text,
            model_name: Some(format!("Local / coli / {}", model_name)),
        }),
        Ok(None) => Err("Coli ASR 返回空结果".into()),
        Err(e) => Err(format!("Coli ASR 失败: {}", e)),
    }
}

async fn run_google_asr(
    path: &PathBuf,
    config: &AsrConfig,
    cancel: CancellationToken,
) -> Result<AsrTranscriptionOutcome, String> {
    let client = GoogleSttClient::new(config.clone());

    match client.recognize_file(path).await {
        Ok(text) => {
            log::info!("Google STT Recognize (sync) succeeded");
            return Ok(AsrTranscriptionOutcome {
                text,
                model_name: HistoryService::initial_asr_model(config),
            });
        }
        Err(e) => {
            log::warn!(
                "Google STT Recognize (sync) failed, falling back to streaming: {}",
                e
            );
        }
    }

    run_streaming_asr(path, config, StreamClient::Google, cancel).await
}

async fn run_streaming_asr(
    path: &PathBuf,
    config: &AsrConfig,
    client: StreamClient,
    cancel: CancellationToken,
) -> Result<AsrTranscriptionOutcome, String> {
    let pcm_data = if matches!(
        config.provider_type,
        AsrProviderType::Baidu | AsrProviderType::Tencent
    ) {
        super::audio_utils::load_pcm16_mono_16k(path)
            .await
            .map_err(|e| e.to_string())?
    } else {
        crate::asr::ogg_decoder::decode_ogg_opus_to_pcm16k(path)?
    };
    if pcm_data.is_empty() {
        return Err("音频文件解码后为空".into());
    }
    if config.provider_type == AsrProviderType::Tencent {
        config
            .validate_for_recognition(super::AsrPhase::Connect)
            .map_err(|e| e.display_message)?;
        if let Some(minutes) = config.max_recording_minutes_limit() {
            if pcm_data.len() > minutes as usize * 60 * tencent_client::PCM_BYTES_PER_SECOND {
                return Err(format!("当前腾讯云模型单次最多识别 {minutes} 分钟音频。"));
            }
        }
    }

    let (tx, rx) = tokio::sync::mpsc::channel::<Vec<u8>>(32);

    let feeder_cancel = cancel.clone();
    let pacing_ms = match client {
        // Tencent paces the stream after repacketizing, including file input.
        StreamClient::Google | StreamClient::Tencent => 0,
        StreamClient::Volcengine
        | StreamClient::FunAsr
        | StreamClient::Qwen
        | StreamClient::QwenInference => 30,
        StreamClient::Soniox | StreamClient::OpenAI => 50,
        StreamClient::GeminiLive | StreamClient::Baidu | StreamClient::ElevenLabs => 100,
        StreamClient::Coli => unreachable!("Coli files use refine_file"),
    };
    tokio::spawn(async move {
        for chunk in pcm_data.chunks(CHUNK_BYTES) {
            if feeder_cancel.is_cancelled() {
                break;
            }
            if tx.send(chunk.to_vec()).await.is_err() {
                break;
            }
            if pacing_ms > 0 {
                tokio::time::sleep(Duration::from_millis(pacing_ms)).await;
            }
        }
    });

    let transcript = Arc::new(FileTranscript::default());
    let on_event = {
        let transcript = Arc::clone(&transcript);
        move |event| transcript.record(event)
    };

    let result = client
        .run(config.clone(), 16_000, 1, rx, cancel.clone(), on_event)
        .await;

    let text = transcript.finish(&cancel, result)?;
    let streaming = file_stream_outcome(config, text)?;
    let Some(provider) = PostRecordingRefineProvider::from_config(config) else {
        return Ok(streaming);
    };
    let result = provider.refine_file(config.clone(), path).await;
    finish_file_refinement(config, streaming, result, &cancel)
}

fn file_stream_outcome(
    config: &AsrConfig,
    mut text: String,
) -> Result<AsrTranscriptionOutcome, String> {
    // Gemini Live can still recover an empty stream with its final pass.
    let require_text = match config.provider_type {
        AsrProviderType::Qwen => Some("Qwen"),
        AsrProviderType::OpenAI => Some("OpenAI"),
        AsrProviderType::ElevenLabs => Some("ElevenLabs"),
        _ => None,
    };
    if let Some(name) = require_text {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(format!("{name} Realtime 返回空结果"));
        }
        if trimmed.len() != text.len() {
            text = trimmed.to_owned();
        }
    }
    Ok(AsrTranscriptionOutcome {
        text,
        model_name: HistoryService::initial_asr_model(config),
    })
}

fn finish_file_refinement(
    config: &AsrConfig,
    streaming: AsrTranscriptionOutcome,
    result: Result<(String, Option<String>), String>,
    cancel: &CancellationToken,
) -> Result<AsrTranscriptionOutcome, String> {
    if cancel.is_cancelled() {
        return Err("转录已取消".into());
    }
    match result {
        Ok((text, model)) => Ok(AsrTranscriptionOutcome {
            text,
            model_name: model.or_else(|| HistoryService::asr_model_from_config(config)),
        }),
        Err(err) => {
            log::warn!(
                "{} batch refinement failed during file transcription, keeping stream: {err}",
                config.provider_type.display_name()
            );
            Ok(streaming)
        }
    }
}

/// File streams report cumulative text. Keep only the last event at the
/// strongest level seen so far, including when that event has empty text.
#[derive(Default)]
struct FileTranscript {
    best: Mutex<Option<AsrEvent>>,
}

impl FileTranscript {
    fn record(&self, event: AsrEvent) {
        fn priority(event: &AsrEvent) -> u8 {
            if event.definite {
                2
            } else {
                u8::from(event.is_final)
            }
        }

        let mut best = self.best.lock().unwrap();
        if best
            .as_ref()
            .is_none_or(|prev| priority(&event) >= priority(prev))
        {
            *best = Some(event);
        }
    }

    fn finish(
        &self,
        cancel: &CancellationToken,
        result: Result<(), super::AsrError>,
    ) -> Result<String, String> {
        if cancel.is_cancelled() {
            return Err("转录已取消".into());
        }
        result.map_err(|e| format!("ASR 流式识别失败: {}", e))?;
        self.best
            .lock()
            .unwrap()
            .take()
            .map(|event| event.text)
            .ok_or_else(|| "ASR 未返回任何结果".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_refinement_preserves_the_stream_on_failure_and_honors_cancellation() {
        use super::super::PostRecordingBatchRefineMode::BatchRefine;
        let mut config = AsrConfig {
            qwen_post_recording_refine: true,
            openai_asr_mode: "realtime".into(),
            openai_asr_post_recording_refine: BatchRefine,
            elevenlabs_post_recording_refine: BatchRefine,
            gemini_post_recording_refine: BatchRefine,
            ..Default::default()
        };
        for key in [
            AsrProviderType::Qwen,
            AsrProviderType::OpenAI,
            AsrProviderType::ElevenLabs,
            AsrProviderType::GeminiLive,
        ] {
            config.provider_type = key;
            let provider = PostRecordingRefineProvider::from_config(&config).unwrap();
            let gemini = key == AsrProviderType::GeminiLive;
            assert_eq!(file_stream_outcome(&config, " ".into()).is_ok(), gemini);
            let cancel = CancellationToken::new();
            let finish = |result| {
                let stream = file_stream_outcome(&config, " 实时 ".into()).unwrap();
                finish_file_refinement(&config, stream, result, &cancel)
            };
            for err in [provider.empty_result_message(), "offline".into()] {
                let kept = finish(Err(err)).unwrap();
                assert_eq!(kept.text, if gemini { " 实时 " } else { "实时" });
                assert!(!kept.model_name.unwrap().contains("batch refine"));
            }
            let refined = finish(Ok(("精修".into(), None))).unwrap();
            assert_eq!(refined.text, "精修");
            assert!(refined.model_name.unwrap().contains("batch refine"));
            cancel.cancel();
            assert_eq!(finish(Ok(("迟到".into(), None))).unwrap_err(), "转录已取消");
            assert_eq!(finish(Err("offline".into())).unwrap_err(), "转录已取消");
        }
    }

    #[test]
    fn file_transcript_keeps_the_last_event_at_the_highest_priority() {
        let cancel = CancellationToken::new();
        assert!(FileTranscript::default().finish(&cancel, Ok(())).is_err());

        let interim = |text: &str| AsrEvent::interim(text.into(), 0);
        let final_only = |text: &str| AsrEvent {
            definite: false,
            ..AsrEvent::committed(text.into())
        };
        let definite = |text: &str| AsrEvent {
            is_final: false,
            ..AsrEvent::committed(text.into())
        };
        for (events, expected) in [
            (vec![interim("a"), interim("b")], "b"),
            (vec![interim("a"), final_only("b"), interim("c")], "b"),
            (vec![final_only("a"), final_only("b")], "b"),
            (vec![interim("a"), final_only("b"), definite("c")], "c"),
            (vec![definite("a"), definite("b"), final_only("c")], "b"),
            (vec![definite("a"), AsrEvent::committed("b".into())], "b"),
            (vec![AsrEvent::committed("a".into()), definite("b")], "b"),
        ] {
            let transcript = FileTranscript::default();
            for event in events {
                transcript.record(event);
            }
            assert_eq!(transcript.finish(&cancel, Ok(())).unwrap(), expected);
        }
    }

    #[test]
    fn late_interim_cannot_replace_an_empty_committed_result() {
        let transcript = FileTranscript::default();
        transcript.record(AsrEvent::committed("初稿".into()));
        transcript.record(AsrEvent::committed(String::new()));
        transcript.record(AsrEvent::interim("迟到的草稿".into(), 0));
        assert_eq!(
            transcript.finish(&CancellationToken::new(), Ok(())),
            Ok(String::new())
        );
    }

    #[test]
    fn file_cancellation_and_transport_failure_take_precedence_over_partial_text() {
        let cancel = CancellationToken::new();
        let transcript = FileTranscript::default();
        transcript.record(AsrEvent::interim("未完成".into(), 0));
        let failed = || Err(crate::asr::AsrError::ConnectionFailed("offline".into()));
        assert_eq!(
            transcript.finish(&cancel, failed()).unwrap_err(),
            "ASR 流式识别失败: Connection failed: offline"
        );
        cancel.cancel();
        transcript.record(AsrEvent::committed("迟到的结果".into()));
        assert_eq!(
            transcript.finish(&cancel, failed()).unwrap_err(),
            "转录已取消"
        );
    }
}
