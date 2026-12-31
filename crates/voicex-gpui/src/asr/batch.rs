//! The device is already closed here. Only the originating dictation session
//! can accept the result and proceed to correction or delivery.
use super::{AsrFailure, AsrProviderType, Mode, file_request, qwen_batch::QwenBatchConfig};
use crate::audio::archive::SealedOpus;
use crate::i18n::tr;
use crate::{Bus, Event, runtime, trace};
use voicex_core::{
    local_asr::{Audio, Cancel},
    settings::AppSettings,
    wav,
};

pub(super) fn config(s: &AppSettings) -> QwenBatchConfig {
    super::AsrConfig::from(s).into()
}

// Original batch clients consume a path. Own a private file for exactly the
// lifetime of the request, including errors, timeout and cancellation.
pub(super) struct Upload(tempfile::TempPath);

impl Upload {
    pub(super) fn to_path_buf(&self) -> std::path::PathBuf {
        self.0.to_path_buf()
    }
}

#[cfg(windows)]
impl Drop for Upload {
    fn drop(&mut self) {
        // TerminateProcess is asynchronous. Retry sharing violations off the
        // runtime while the cancelled CLI or a blocking reader releases the file.
        if let Err(e) = std::fs::remove_file(&self.0) {
            if e.kind() == std::io::ErrorKind::NotFound {
                return;
            }
            let path = self.0.to_path_buf();
            runtime::spawn_blocking(move || {
                for delay in [10, 30, 100, 300, 1000] {
                    std::thread::sleep(std::time::Duration::from_millis(delay));
                    match std::fs::remove_file(&path) {
                        Ok(()) => return,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
                        Err(e) if delay == 1000 => {
                            log::error!("Temporary ASR audio cleanup failed: {e}")
                        }
                        _ => {}
                    }
                }
            });
        }
    }
}

pub(super) fn file(
    ext: &str,
    write: impl FnOnce(&mut std::fs::File) -> Result<(), String>,
) -> Result<Upload, String> {
    let mut f = tempfile::Builder::new()
        .suffix(&format!(".{ext}"))
        .tempfile()
        .map_err(|e| e.to_string())?;
    write(f.as_file_mut())?;
    Ok(Upload(f.into_temp_path()))
}

// Path-based clients can write the recording directly without another full PCM allocation.
fn encode(audio: Audio, mut out: impl std::io::Write) -> Result<(), String> {
    let (rate, samples) = audio.pcm16();
    let len = std::mem::size_of_val(samples);
    out.write_all(&wav::pcm16_header(rate, 1, len)?)
        .map_err(|e| e.to_string())?;
    let mut buffer = [0u8; 8192];
    for chunk in samples.chunks(buffer.len() / 2) {
        let bytes = &mut buffer[..std::mem::size_of_val(chunk)];
        for (dst, sample) in bytes.chunks_exact_mut(2).zip(chunk) {
            dst.copy_from_slice(&sample.to_le_bytes());
        }
        out.write_all(bytes).map_err(|e| e.to_string())?;
    }
    Ok(())
}

impl super::Route {
    pub fn uploads_opus(self) -> bool {
        use super::{AsrPipelineMode, Engine};
        matches!(
            self,
            Self::Qwen(Mode::Batch | Mode::Refine)
                | Self::Provider(
                    Engine::Gemini
                        | Engine::Cohere
                        | Engine::OpenAI
                        | Engine::Eleven
                        | Engine::Step
                        | Engine::DeepSeek,
                    AsrPipelineMode::Batch | AsrPipelineMode::RealtimeWithFinalPass
                )
        )
    }
}

// Keep the sealed file with its PCM source while waiting for the final stream result.
pub struct Recording {
    pub audio: Audio,
    pub opus: Option<SealedOpus>,
}

pub struct Request {
    pub id: u64,
    pub route: super::Route,
    pub audio: Audio,
    pub opus: Option<SealedOpus>,
    pub realtime: Option<String>,
    pub cancel: Cancel,
}

pub struct Transcript {
    pub text: String,
    pub model: String,
    pub duration_ms: i64,
    pub notice: Option<&'static str>,
}

pub(super) async fn transcribe(
    config: &QwenBatchConfig,
    filename: &str,
    mime: &str,
    bytes: &[u8],
) -> Result<String, String> {
    config
        .transcribe(&super::upload_client(), filename, mime, bytes)
        .await
        .map_err(|err| super::failure_text(AsrFailure::from_error(AsrProviderType::Qwen, &err)))
}
fn localize_timeout(reason: String) -> String {
    if file_request::timed_out(&reason) {
        tr("请求超时，请重试").into()
    } else {
        reason
    }
}
impl Request {
    pub fn start(
        self,
        bus: Bus,
        settings: Option<&AppSettings>,
        db: Option<&voicex_core::storage::Database>,
    ) {
        use super::Route;
        let Some(s) = settings else {
            let _ = bus.try_send(Event::Failed(self.id, tr("无法读取识别配置").into()));
            return;
        };
        if let Err(e) = super::providers::validate_shared_key(s) {
            let _ = bus.try_send(Event::Failed(self.id, e));
            return;
        }
        let (route, _, _, _, has_key) = Route::resolve(s);
        if route != self.route || self.route.refine() != self.realtime.is_some() {
            let _ = bus.try_send(Event::Failed(
                self.id,
                tr("识别设置已改变，请重新听写").into(),
            ));
            return;
        }
        if let Err(e) = route.validate(s) {
            let _ = bus.try_send(Event::Failed(self.id, e));
            return;
        }
        match self.route {
            Route::Provider(..) | Route::Local => {
                let config = if route == Route::Local {
                    // Fresh Lab settings use a credential-free legacy default.
                    let mut local = s.clone();
                    local.asr_provider_type = super::Engine::Transcribe.id().into();
                    super::AsrConfig::from(&local)
                } else {
                    super::AsrConfig::from(s)
                };
                let task = crate::connection_check::AsrCall::new(s, Some(&bus))
                    .run(self.run_shared(config));
                runtime::spawn(async move {
                    if let Some(event) = task.await {
                        let _ = bus.try_send(event);
                    }
                });
                return;
            }
            Route::Volcengine(super::AsrPipelineMode::Batch) => {
                let config = super::Realtime::new(s, db);
                let task = crate::connection_check::AsrCall::new(s, Some(&bus))
                    .run(self.run_volcengine(config));
                runtime::spawn(async move {
                    if let Some(event) = task.await {
                        let _ = bus.try_send(event);
                    }
                });
                return;
            }
            Route::Qwen(Mode::Batch | Mode::Refine) if has_key => {}
            _ => {
                let _ = bus.try_send(Event::Failed(self.id, tr("请检查批处理配置和凭证").into()));
                return;
            }
        }
        let config = config(s);
        let model = s.qwen_asr_model.clone();
        let task =
            crate::connection_check::AsrCall::new(s, Some(&bus)).run(self.run(config, model));
        runtime::spawn(async move {
            if let Some(event) = task.await {
                let _ = bus.try_send(event);
            }
        });
    }

    async fn run_shared(self, mut config: super::AsrConfig) -> Option<Event> {
        use super::{model_name::ModelName, refinement::PostRecordingRefineProvider};
        let id = self.id;
        let duration_ms = self.audio.duration_ms();
        let timeout =
            file_request::file_asr_timeout(config.provider_type, Some(duration_ms as u64));
        let token = tokio_util::sync::CancellationToken::new();
        let first = ModelName::initial_asr_model(&config).unwrap_or_default();
        let provider = config.provider_type;
        if let Err(e) = config.validate_for_recognition(super::AsrPhase::Finalizing) {
            return Some(Event::Failed(id, super::failure_text(e)));
        }

        let task = async {
            let wav;
            let path = if let Some(opus) = self.opus {
                drop(self.audio);
                opus.into_path()
            } else {
                wav = runtime::blocking(move || file("wav", |out| encode(self.audio, out))).await?;
                wav.to_path_buf()
            };
            let _guard = token.clone().drop_guard();
            if let Some(provider) = PostRecordingRefineProvider::from_config(&config) {
                let model = ModelName::asr_model_from_config(&config);
                let text = provider.refine_file(config, &path).await?;
                return Ok((text, model));
            }
            let result = super::transcribe_audio_path_detailed(&path, &mut config, token).await?;
            Ok::<_, String>((result.text, result.model_name))
        };
        let result =
            file_request::wait_for_file_asr(self.cancel.cancelled(), timeout, task).await?;
        let (text, model, notice) = match result {
            Ok((text, model)) if !text.trim().is_empty() => {
                (text.trim().to_string(), model.unwrap_or(first), None)
            }
            failure => {
                if let Some(text) = self.realtime.filter(|t| !t.trim().is_empty()) {
                    if let Err(reason) = failure {
                        crate::connection_check::asr_failure(&AsrFailure::from_raw_reason(
                            provider,
                            super::AsrPhase::Finalizing,
                            &reason,
                        ));
                    }
                    trace::mark(id, "refine_failed");
                    (text, first, Some(tr("精修失败，已使用实时识别结果")))
                } else {
                    let message = failure
                        .err()
                        .map(|e| super::display_error(provider, &e))
                        .unwrap_or_else(|| tr("没有检测到语音，请重试").into());
                    return Some(Event::Failed(id, message));
                }
            }
        };
        Some(Event::BatchDone(
            id,
            Transcript {
                text,
                model,
                duration_ms,
                notice,
            },
        ))
    }

    // The WebSocket client encodes the paced PCM feed for the nostream endpoint.
    // Build it only after the device has been released. No audio file is needed.
    pub(super) async fn run_volcengine(self, config: super::Realtime) -> Option<Event> {
        let id = self.id;
        let duration_ms = self.audio.duration_ms();
        let limit = file_request::file_asr_timeout(config.provider(), Some(duration_ms as u64));
        let model = config.history_model();
        let task = async {
            let pcm = runtime::blocking(move || {
                let (rate, samples) = self.audio.pcm16();
                let pcm = samples
                    .iter()
                    .flat_map(|n| n.to_le_bytes())
                    .collect::<Vec<_>>();
                let pcm = if rate == 16000 {
                    pcm
                } else {
                    super::pcm::resample_to_16k(&pcm, rate)
                };
                Ok(pcm)
            })
            .await?;
            super::sample::recognize_pcm(config, pcm).await
        };
        let result = file_request::wait_for_file_asr(self.cancel.cancelled(), limit, task).await?;
        Some(match result {
            Ok(text) if !text.trim().is_empty() => Event::BatchDone(
                id,
                Transcript {
                    text: text.trim().into(),
                    duration_ms,
                    model,
                    notice: None,
                },
            ),
            Ok(_) => Event::Failed(id, tr("没有检测到语音，请重试").into()),
            Err(e) => Event::Failed(id, localize_timeout(e)),
        })
    }

    pub(super) async fn run(
        self,
        config: QwenBatchConfig,
        realtime_model: String,
    ) -> Option<Event> {
        let Self {
            route: _,
            id,
            audio,
            opus,
            realtime,
            cancel,
        } = self;
        let duration_ms = audio.duration_ms();
        let timeout =
            file_request::file_asr_timeout(AsrProviderType::Qwen, Some(duration_ms as u64));
        let task = async {
            if let Some(opus) = opus {
                drop(audio);
                let data = tokio::fs::read(opus.into_path())
                    .await
                    .map_err(|e| e.to_string())?;
                return transcribe(&config, "recording.ogg", "audio/ogg", &data).await;
            }
            let data = runtime::blocking(move || {
                let mut bytes = Vec::new();
                bytes
                    .try_reserve_exact(44 + std::mem::size_of_val(audio.pcm16().1))
                    .map_err(|e| e.to_string())?;
                encode(audio, &mut bytes)?;
                Ok(bytes)
            })
            .await?;
            transcribe(&config, "recording.wav", "audio/wav", &data).await
        };
        let result = file_request::wait_for_file_asr(cancel.cancelled(), timeout, task).await?;
        let (text, model, notice) = match result {
            Ok(text) if !text.is_empty() => (
                text,
                super::models::qwen_batch_history_model(
                    realtime.is_some().then_some(&realtime_model),
                    &config.qwen_batch_model,
                ),
                None,
            ),
            failure => {
                trace::mark(
                    id,
                    if failure.is_ok() {
                        "batch_empty"
                    } else {
                        "batch_failed"
                    },
                );
                let Some(text) = realtime.filter(|text| !text.trim().is_empty()) else {
                    let message = failure
                        .err()
                        .map(localize_timeout)
                        .unwrap_or_else(|| tr("没有检测到语音，请重试").into());
                    return Some(Event::Failed(id, message));
                };
                let notice = if failure.is_ok() {
                    tr("Qwen 精修未识别到有效语音，已保留实时结果。")
                } else {
                    tr("Qwen 精修失败，已保留实时结果")
                };
                trace::mark(id, "refine_kept_realtime");
                (
                    text,
                    super::models::qwen_history_model(&realtime_model),
                    Some(notice),
                )
            }
        };
        Some(Event::BatchDone(
            id,
            Transcript {
                text,
                model,
                duration_ms,
                notice,
            },
        ))
    }
}

#[test]
fn cloud_final_passes_use_the_same_upload_as_batch() {
    use super::{AsrPipelineMode::*, Engine, Route};
    for engine in [Engine::Gemini, Engine::Eleven, Engine::OpenAI] {
        assert!(Route::Provider(engine, Batch).uploads_opus());
        assert!(Route::Provider(engine, RealtimeWithFinalPass).uploads_opus());
        assert!(!Route::Provider(engine, Realtime).uploads_opus());
    }
    assert!(Route::Qwen(Mode::Refine).uploads_opus());
    assert!(!Route::Provider(Engine::Mimo, Batch).uploads_opus());
    assert!(!Route::Provider(Engine::Coli, RealtimeWithFinalPass).uploads_opus());
    assert!(!Route::Volcengine(RealtimeWithFinalPass).uploads_opus());
}

#[test]
fn wav_upload_preserves_partial_final_chunk_and_is_removed_on_drop() {
    let samples: Vec<_> = (-5000i16..5001).collect();
    let mut audio = Audio::new(48000).unwrap();
    audio.append(&samples).unwrap();
    let upload = file("wav", |out| encode(audio, out)).unwrap();
    let path = upload.to_path_buf();
    let bytes = std::fs::read(&path).unwrap();
    let wav = wav::parse_pcm16(&bytes).unwrap();
    assert_eq!(wav.sample_rate, 48000);
    assert!(
        wav.data
            .iter()
            .copied()
            .eq(samples.into_iter().flat_map(i16::to_le_bytes))
    );
    drop(upload);
    assert!(!path.exists());
}
