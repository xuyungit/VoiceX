use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::asr::baidu_client;
use crate::asr::funasr_client::qwen_uses_inference_protocol;
use crate::asr::tencent_client;
use crate::asr::{
    AsrClient, AsrConfig, AsrEvent, AsrProviderType, CohereTranscriptionClient, ColiAsrClient,
    ColiRefinementMode, DeepSeekTranscriptionClient, ElevenLabsRealtimeClient, ElevenLabsRecognitionMode,
    ElevenLabsTranscriptionClient, FunAsrRealtimeClient, GeminiLiveClient,
    GeminiTranscriptionClient, GoogleSttClient, MimoTranscriptionClient, OpenAIRealtimeClient,
    OpenAITranscriptionClient, QwenLocalAsrClient, QwenRealtimeClient, QwenRecognitionMode,
    QwenTranscriptionClient, SonioxClient, StepAudioTranscriptionClient, TranscribeLocalAsrClient,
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
    match config.provider_type {
        AsrProviderType::Coli => run_coli_asr(path, config).await,
        AsrProviderType::QwenLocal => run_qwen_local_asr(path, config).await,
        AsrProviderType::TranscribeLocal => run_transcribe_local_asr(path, config, cancel).await,
        AsrProviderType::FunAsr => run_streaming_asr(path, config, cancel).await,
        AsrProviderType::Qwen => run_qwen_asr(path, config, cancel).await,
        AsrProviderType::Gemini => run_gemini_asr(path, config).await,
        AsrProviderType::GeminiLive => run_gemini_live_asr(path, config, cancel).await,
        AsrProviderType::Cohere => run_cohere_asr(path, config).await,
        AsrProviderType::OpenAI => run_openai_asr(path, config, cancel).await,
        AsrProviderType::ElevenLabs => run_elevenlabs_asr(path, config, cancel).await,
        AsrProviderType::StepAudio => run_stepaudio_asr(path, config).await,
        AsrProviderType::Mimo => run_mimo_asr(path, config).await,
        AsrProviderType::DeepSeek => {
            let client = DeepSeekTranscriptionClient::new(config.deepseek_api_key.clone());
            let text = client
                .transcribe_file(path)
                .await
                .map_err(|e| format!("DeepSeek ASR 失败: {e}"))?;
            Ok(AsrTranscriptionOutcome {
                text,
                model_name: Some("DeepSeek ASR".to_string()),
            })
        }
        AsrProviderType::Google => run_google_asr(path, config, cancel).await,
        _ => run_streaming_asr(path, config, cancel).await,
    }
}

async fn run_stepaudio_asr(
    path: &PathBuf,
    config: &AsrConfig,
) -> Result<AsrTranscriptionOutcome, String> {
    let client = StepAudioTranscriptionClient::new(config.clone());
    let text = client
        .transcribe_file(path)
        .await
        .map_err(|e| format!("StepAudio ASR 失败: {}", e))?;
    Ok(AsrTranscriptionOutcome {
        text,
        model_name: HistoryService::format_provider_model("StepAudio", &config.stepaudio_model),
    })
}

async fn run_qwen_local_asr(
    path: &PathBuf,
    config: &AsrConfig,
) -> Result<AsrTranscriptionOutcome, String> {
    let client = QwenLocalAsrClient::new(config.clone());
    let text = client
        .transcribe_file(path)
        .await
        .map_err(|e| format!("Qwen 本地 ASR 失败: {}", e))?;
    Ok(AsrTranscriptionOutcome {
        text,
        model_name: HistoryService::format_provider_model(
            "Qwen3-ASR",
            &config.qwen_local_model,
        ),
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
        model_name: HistoryService::format_provider_model(
            "transcribe.cpp",
            &config.transcribe_local_model,
        ),
    })
}

async fn run_mimo_asr(
    path: &PathBuf,
    config: &AsrConfig,
) -> Result<AsrTranscriptionOutcome, String> {
    let client = MimoTranscriptionClient::new(config.clone());
    let text = client
        .transcribe_file(path)
        .await
        .map_err(|e| format!("MiMo ASR 失败: {}", e))?;
    Ok(AsrTranscriptionOutcome {
        text,
        model_name: HistoryService::format_provider_model("MiMo", &config.mimo_model),
    })
}

async fn run_qwen_asr(
    path: &PathBuf,
    config: &AsrConfig,
    cancel: CancellationToken,
) -> Result<AsrTranscriptionOutcome, String> {
    if config.qwen_recognition_mode == QwenRecognitionMode::Batch {
        let client = QwenTranscriptionClient::new(config.clone());
        let text = client
            .transcribe_file(path)
            .await
            .map_err(|e| format!("Qwen ASR 失败: {}", e))?;
        return Ok(AsrTranscriptionOutcome {
            text,
            model_name: HistoryService::qwen_batch_model_name(&config.qwen_batch_model),
        });
    }

    let streaming = run_streaming_asr(path, config, cancel).await?;
    let trimmed_streaming = streaming.text.trim().to_string();
    if trimmed_streaming.is_empty() {
        return Err("Qwen Realtime 返回空结果".into());
    }

    if !config.post_recording_batch_refine_enabled() {
        return Ok(AsrTranscriptionOutcome {
            text: trimmed_streaming,
            model_name: HistoryService::format_provider_model("Qwen", &config.qwen_model),
        });
    }

    let client = QwenTranscriptionClient::new(config.clone());
    match client.transcribe_file(path).await {
        Ok(refined) => {
            let refined = refined.trim().to_string();
            if refined.is_empty() {
                log::warn!(
                    "Qwen batch refine returned empty result during transcription; falling back to realtime transcript"
                );
                Ok(AsrTranscriptionOutcome {
                    text: trimmed_streaming,
                    model_name: HistoryService::format_provider_model("Qwen", &config.qwen_model),
                })
            } else {
                Ok(AsrTranscriptionOutcome {
                    text: refined,
                    model_name: HistoryService::qwen_realtime_batch_refine_model_name(
                        &config.qwen_model,
                        &config.qwen_batch_model,
                    ),
                })
            }
        }
        Err(err) => {
            log::warn!(
                "Qwen batch refine failed during transcription; falling back to realtime transcript: {}",
                err
            );
            Ok(AsrTranscriptionOutcome {
                text: trimmed_streaming,
                model_name: HistoryService::format_provider_model("Qwen", &config.qwen_model),
            })
        }
    }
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

async fn run_gemini_asr(
    path: &PathBuf,
    config: &AsrConfig,
) -> Result<AsrTranscriptionOutcome, String> {
    let client = GeminiTranscriptionClient::new(config.clone());
    let text = client
        .transcribe_file(path)
        .await
        .map_err(|e| format!("Gemini ASR 失败: {}", e))?;
    Ok(AsrTranscriptionOutcome {
        text,
        model_name: HistoryService::format_provider_model("Gemini", &config.gemini_model),
    })
}

async fn run_gemini_live_asr(
    path: &PathBuf,
    config: &AsrConfig,
    cancel: CancellationToken,
) -> Result<AsrTranscriptionOutcome, String> {
    let streaming = run_streaming_asr(path, config, cancel.clone()).await?;
    if !config.post_recording_batch_refine_enabled() {
        return Ok(streaming);
    }
    let result = GeminiTranscriptionClient::new(config.clone())
        .transcribe_file(path)
        .await;
    if cancel.is_cancelled() {
        return Err("转录已取消".into());
    }
    match result {
        Ok(text) if !text.trim().is_empty() => Ok(AsrTranscriptionOutcome {
            text: text.trim().to_string(),
            model_name: HistoryService::gemini_realtime_batch_refine_model_name(&config.gemini_live_model, &config.gemini_model),
        }),
        Ok(_) => {
            log::warn!("Gemini batch refinement returned empty text; keeping live transcription");
            Ok(streaming)
        }
        Err(err) => {
            log::warn!(
                "Gemini batch refinement failed; keeping live transcription: {}",
                err
            );
            Ok(streaming)
        }
    }
}

async fn run_cohere_asr(
    path: &PathBuf,
    config: &AsrConfig,
) -> Result<AsrTranscriptionOutcome, String> {
    let client = CohereTranscriptionClient::new(config.clone());
    let text = client
        .transcribe_file(path)
        .await
        .map_err(|e| format!("Cohere ASR 失败: {}", e))?;
    Ok(AsrTranscriptionOutcome {
        text,
        model_name: HistoryService::format_provider_model("Cohere", &config.cohere_model),
    })
}

async fn run_openai_asr(
    path: &PathBuf,
    config: &AsrConfig,
    cancel: CancellationToken,
) -> Result<AsrTranscriptionOutcome, String> {
    if config.openai_asr_mode == "realtime" {
        let streaming = run_streaming_asr(path, config, cancel).await?;
        let trimmed_streaming = streaming.text.trim().to_string();
        if trimmed_streaming.is_empty() {
            return Err("OpenAI Realtime 返回空结果".into());
        }

        if !config.post_recording_batch_refine_enabled() {
            return Ok(AsrTranscriptionOutcome {
                text: trimmed_streaming,
                model_name: HistoryService::format_provider_model(
                    "OpenAI Realtime",
                    &config.openai_asr_model,
                ),
            });
        }

        let client = OpenAITranscriptionClient::new(config.openai_refinement_config());
        return match client.transcribe_file(path).await {
            Ok(refined) => {
                let refined = refined.trim().to_string();
                if refined.is_empty() {
                    log::warn!(
                        "OpenAI batch refine returned empty result during transcription; falling back to realtime transcript"
                    );
                    Ok(AsrTranscriptionOutcome {
                        text: trimmed_streaming,
                        model_name: HistoryService::format_provider_model(
                            "OpenAI Realtime",
                            &config.openai_asr_model,
                        ),
                    })
                } else {
                    Ok(AsrTranscriptionOutcome {
                        text: refined,
                        model_name: HistoryService::openai_realtime_batch_refine_model_name(
                            &config.openai_asr_model,
                            &config.openai_asr_refine_model,
                        ),
                    })
                }
            }
            Err(err) => {
                log::warn!(
                    "OpenAI batch refine failed during transcription; falling back to realtime transcript: {}",
                    err
                );
                Ok(AsrTranscriptionOutcome {
                    text: trimmed_streaming,
                    model_name: HistoryService::format_provider_model(
                        "OpenAI Realtime",
                        &config.openai_asr_model,
                    ),
                })
            }
        };
    }

    let client = OpenAITranscriptionClient::new(config.clone());
    let text = client
        .transcribe_file(path)
        .await
        .map_err(|e| format!("OpenAI ASR 失败: {}", e))?;
    Ok(AsrTranscriptionOutcome {
        text,
        model_name: HistoryService::format_provider_model("OpenAI", &config.openai_asr_model),
    })
}

async fn run_elevenlabs_asr(
    path: &PathBuf,
    config: &AsrConfig,
    cancel: CancellationToken,
) -> Result<AsrTranscriptionOutcome, String> {
    match config.elevenlabs_recognition_mode {
        ElevenLabsRecognitionMode::Batch => {
            let client = ElevenLabsTranscriptionClient::new(config.clone());
            let text = client
                .transcribe_file(path)
                .await
                .map_err(|e| format!("ElevenLabs ASR 失败: {}", e))?;
            Ok(AsrTranscriptionOutcome {
                text,
                model_name: HistoryService::elevenlabs_batch_model_name(
                    &config.elevenlabs_batch_model,
                ),
            })
        }
        ElevenLabsRecognitionMode::Realtime => {
            let streaming = run_streaming_asr(path, config, cancel).await?;
            let trimmed_streaming = streaming.text.trim().to_string();
            if trimmed_streaming.is_empty() {
                return Err("ElevenLabs Realtime 返回空结果".into());
            }

            if !config.post_recording_batch_refine_enabled() {
                return Ok(AsrTranscriptionOutcome {
                    text: trimmed_streaming,
                    model_name: HistoryService::elevenlabs_realtime_model_name(
                        &config.elevenlabs_realtime_model,
                    ),
                });
            }

            let client = ElevenLabsTranscriptionClient::new(config.clone());
            match client.transcribe_file(path).await {
                Ok(refined) => {
                    let refined = refined.trim().to_string();
                    if refined.is_empty() {
                        log::warn!(
                            "ElevenLabs batch refine returned empty result during transcription; falling back to realtime transcript"
                        );
                        Ok(AsrTranscriptionOutcome {
                            text: trimmed_streaming,
                            model_name: HistoryService::elevenlabs_realtime_model_name(
                                &config.elevenlabs_realtime_model,
                            ),
                        })
                    } else {
                        Ok(AsrTranscriptionOutcome {
                            text: refined,
                            model_name: HistoryService::elevenlabs_realtime_batch_refine_model_name(
                                &config.elevenlabs_realtime_model,
                                &config.elevenlabs_batch_model,
                            ),
                        })
                    }
                }
                Err(err) => {
                    log::warn!(
                        "ElevenLabs batch refine failed during transcription; falling back to realtime transcript: {}",
                        err
                    );
                    Ok(AsrTranscriptionOutcome {
                        text: trimmed_streaming,
                        model_name: HistoryService::elevenlabs_realtime_model_name(
                            &config.elevenlabs_realtime_model,
                        ),
                    })
                }
            }
        }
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
                model_name: Some("Google / chirp_3".to_string()),
            });
        }
        Err(e) => {
            log::warn!(
                "Google STT Recognize (sync) failed, falling back to streaming: {}",
                e
            );
        }
    }

    run_streaming_asr(path, config, cancel).await
}

async fn run_streaming_asr(
    path: &PathBuf,
    config: &AsrConfig,
    cancel: CancellationToken,
) -> Result<AsrTranscriptionOutcome, String> {
    let pcm_data = if matches!(config.provider_type, AsrProviderType::Baidu | AsrProviderType::Tencent) {
        super::audio_utils::load_pcm16_mono_16k(path).await.map_err(|e| e.to_string())?
    } else {
        crate::asr::ogg_decoder::decode_ogg_opus_to_pcm16k(path)?
    };
    if pcm_data.is_empty() {
        return Err("音频文件解码后为空".into());
    }
    if config.provider_type == AsrProviderType::Tencent {
        config.validate_for_recognition(super::AsrPhase::Connect).map_err(|e| e.display_message)?;
        if let Some(minutes) = config.max_recording_minutes_limit() {
            if pcm_data.len() > minutes as usize * 60 * tencent_client::PCM_BYTES_PER_SECOND {
                return Err(format!("当前腾讯云模型单次最多识别 {minutes} 分钟音频。"));
            }
        }
    }

    let (tx, rx) = tokio::sync::mpsc::channel::<Vec<u8>>(32);

    let feeder_cancel = cancel.clone();
    let pacing_ms: u64 = match config.provider_type {
        // Tencent paces the stream after repacketizing, including file input.
        AsrProviderType::Google | AsrProviderType::Tencent => 0,
        AsrProviderType::FunAsr => 30,
        AsrProviderType::Gemini => unreachable!("Gemini should use file-based transcription"),
        AsrProviderType::GeminiLive | AsrProviderType::Baidu => 100,
        AsrProviderType::Soniox => 50,
        AsrProviderType::Cohere => unreachable!("Cohere should use file-based transcription"),
        AsrProviderType::OpenAI if config.openai_asr_mode == "realtime" => 50,
        AsrProviderType::OpenAI => unreachable!("OpenAI should use file-based transcription"),
        AsrProviderType::ElevenLabs => 100,
        AsrProviderType::StepAudio => unreachable!("StepAudio should use file-based transcription"),
        _ => 30,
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

    let history = if config.enable_context {
        HistoryService::new().get_recent_history(3)
    } else {
        Vec::new()
    };

    let result = match config.provider_type {
        AsrProviderType::Volcengine => {
            let client = AsrClient::new(config.clone());
            client
                .stream_session(16000, 1, rx, cancel.clone(), history, on_event)
                .await
        }
        AsrProviderType::Google => {
            let client = GoogleSttClient::new(config.clone());
            client
                .stream_session(16000, 1, rx, cancel.clone(), history, on_event)
                .await
        }
        AsrProviderType::FunAsr => {
            let client = FunAsrRealtimeClient::new(config.clone());
            client
                .stream_session(16000, 1, rx, cancel.clone(), history, on_event)
                .await
        }
        AsrProviderType::Qwen => {
            if qwen_uses_inference_protocol(&config.qwen_model) {
                let client = FunAsrRealtimeClient::new_qwen(config.clone());
                client
                    .stream_session(16000, 1, rx, cancel.clone(), history, on_event)
                    .await
            } else {
                let client = QwenRealtimeClient::new(config.clone());
                client
                    .stream_session(16000, 1, rx, cancel.clone(), history, on_event)
                    .await
            }
        }
        AsrProviderType::Gemini => {
            unreachable!("Gemini should use file-based transcription")
        }
        AsrProviderType::GeminiLive => {
            let client = GeminiLiveClient::new(config.clone());
            client
                .stream_session(16000, 1, rx, cancel.clone(), history, on_event)
                .await
        }
        AsrProviderType::Cohere => {
            unreachable!("Cohere should use file-based transcription")
        }
        AsrProviderType::OpenAI => {
            if config.openai_asr_mode != "realtime" {
                unreachable!("OpenAI batch should use file-based transcription")
            }
            let client = OpenAIRealtimeClient::new(config.clone());
            client
                .stream_session(16000, 1, rx, cancel.clone(), history, on_event)
                .await
        }
        AsrProviderType::ElevenLabs => {
            if config.elevenlabs_recognition_mode != ElevenLabsRecognitionMode::Realtime {
                unreachable!("ElevenLabs batch should use file-based transcription")
            }
            let client = ElevenLabsRealtimeClient::new(config.clone());
            client
                .stream_session(16000, 1, rx, cancel.clone(), history, on_event)
                .await
        }
        AsrProviderType::Soniox => {
            let client = SonioxClient::new(config.clone());
            client
                .stream_session(16000, 1, rx, cancel.clone(), history, on_event)
                .await
        }
        AsrProviderType::StepAudio => {
            unreachable!("StepAudio should use file-based transcription")
        }
        AsrProviderType::Mimo => {
            unreachable!("MiMo should use file-based transcription")
        }
        AsrProviderType::DeepSeek => unreachable!("DeepSeek should use file-based transcription"),
        AsrProviderType::Baidu => {
            baidu_client::stream_session(
                &config.baidu_api_key,
                16_000,
                1,
                rx,
                cancel.clone(),
                on_event,
            )
            .await
        }
        AsrProviderType::Tencent => {
            tencent_client::stream_session(config, 16_000, 1, rx, cancel.clone(), on_event).await
        }
        AsrProviderType::QwenLocal | AsrProviderType::TranscribeLocal => {
            unreachable!("Local batch ASR should use file-based transcription")
        }
        AsrProviderType::Coli => {
            unreachable!("Coli should use refine_file path")
        }
    };

    Ok(AsrTranscriptionOutcome {
        text: transcript.finish(&cancel, result)?,
        model_name: streaming_model_name(config),
    })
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

fn streaming_model_name(config: &AsrConfig) -> Option<String> {
    match config.provider_type {
        AsrProviderType::Google => Some("Google / chirp_3".to_string()),
        AsrProviderType::FunAsr => {
            HistoryService::format_provider_model("Fun-ASR", &config.funasr_model)
        }
        AsrProviderType::Qwen => HistoryService::format_provider_model("Qwen", &config.qwen_model),
        AsrProviderType::GeminiLive => {
            HistoryService::format_provider_model("Gemini Live", &config.gemini_live_model)
        }
        AsrProviderType::OpenAI if config.openai_asr_mode == "realtime" => {
            HistoryService::format_provider_model("OpenAI Realtime", &config.openai_asr_model)
        }
        AsrProviderType::ElevenLabs => {
            HistoryService::elevenlabs_realtime_model_name(&config.elevenlabs_realtime_model)
        }
        AsrProviderType::Soniox => {
            HistoryService::format_provider_model("Soniox", &config.soniox_model)
        }
        AsrProviderType::Baidu => {
            HistoryService::format_provider_model(config.provider_type.display_name(), &baidu_client::model())
        }
        AsrProviderType::Tencent => HistoryService::format_provider_model(
            config.provider_type.display_name(), &config.tencent_asr_model,
        ),
        AsrProviderType::Volcengine if config.ws_url.contains("bigmodel_nostream") => {
            Some("Volcengine / bigmodel_nostream".to_string())
        }
        AsrProviderType::Volcengine if config.enable_nonstream => {
            Some("Volcengine / bigmodel_async + native two-pass".to_string())
        }
        AsrProviderType::Volcengine => Some("Volcengine / bigmodel_async".to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_transcript_matches_reverse_search_for_all_short_flag_sequences() {
        let cancel = CancellationToken::new();
        for len in 0..=7 {
            for flags in 0..4_u32.pow(len) {
                let transcript = FileTranscript::default();
                let mut events = Vec::new();
                for index in 0..len {
                    let bits = flags >> (2 * index);
                    let mut event = AsrEvent::interim(index.to_string(), 0);
                    event.definite = bits & 1 != 0;
                    event.is_final = bits & 2 != 0;
                    transcript.record(event.clone());
                    events.push(event);
                }
                let expected = events
                    .iter()
                    .rev()
                    .find(|e| e.definite)
                    .or_else(|| events.iter().rev().find(|e| e.is_final))
                    .or_else(|| events.last())
                    .map(|e| e.text.clone())
                    .ok_or_else(|| "ASR 未返回任何结果".to_string());
                assert_eq!(
                    transcript.finish(&cancel, Ok(())),
                    expected,
                    "{len} {flags}"
                );
            }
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
