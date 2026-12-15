//! The device is already closed here. Only the originating dictation session
//! can accept the result and proceed to correction or delivery.
use super::{AsrFailure, AsrProviderType, Mode, file_request, qwen_batch::QwenBatchConfig};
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
pub(super) fn file(ext: &str, bytes: &[u8]) -> Result<tempfile::TempPath, String> {
    use std::io::Write;
    let mut f = tempfile::Builder::new()
        .suffix(&format!(".{ext}"))
        .tempfile()
        .map_err(|e| e.to_string())?;
    f.write_all(bytes).map_err(|e| e.to_string())?;
    Ok(f.into_temp_path())
}

fn encode(audio: Audio) -> Result<Vec<u8>, String> {
    let (rate, samples) = audio.pcm16();
    let len = std::mem::size_of_val(samples);
    let mut data = Vec::with_capacity(44 + len);
    data.extend_from_slice(&wav::pcm16_header(rate, 1, len)?);
    data.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
    Ok(data)
}

pub struct Request {
    pub id: u64,
    pub route: super::Route,
    pub audio: Audio,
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
    static CLIENT: std::sync::LazyLock<reqwest::Client> =
        std::sync::LazyLock::new(reqwest::Client::new);
    config
        .transcribe(&CLIENT, filename, mime, bytes)
        .await
        .map_err(|err| super::failure_text(AsrFailure::from_error(AsrProviderType::Qwen, &err)))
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
                runtime::spawn(async move {
                    if let Some(event) = self.run_shared(config).await {
                        let _ = bus.try_send(event);
                    }
                });
                return;
            }
            Route::Volcengine(super::AsrPipelineMode::Batch) => {
                let config = super::Realtime::new(s, db);
                runtime::spawn(async move {
                    if let Some(event) = self.run_volcengine(config).await {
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
        runtime::spawn(async move {
            if let Some(event) = self.run(config, model).await {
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
        let _guard = token.clone().drop_guard();
        let first = ModelName::initial_asr_model(&config).unwrap_or_default();
        let provider = config.provider_type;
        if let Err(e) = config.validate_for_recognition(super::AsrPhase::Finalizing) {
            return Some(Event::Failed(id, super::failure_text(e)));
        }

        let task = async {
            let audio = runtime::blocking(move || file("wav", &encode(self.audio)?)).await?;
            let path = audio.to_path_buf();
            if let Some(provider) = PostRecordingRefineProvider::from_config(&config) {
                let model = provider.target_model_name(&config);
                let (text, resolved) = provider.refine_file(config, &path).await?;
                return Ok((text, resolved.or(model)));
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

    // The nostream endpoint still consumes a paced PCM WebSocket stream.
    // Build it only after the device has been released. No audio file is needed.
    pub(super) async fn run_volcengine(self, config: super::Realtime) -> Option<Event> {
        let id = self.id;
        let duration_ms = self.audio.duration_ms();
        let limit = file_request::file_asr_timeout(config.provider(), Some(duration_ms as u64));
        let model = config.model().to_owned();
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
            Err(e) => Event::Failed(id, e),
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
            realtime,
            cancel,
        } = self;
        let duration_ms = audio.duration_ms();
        let timeout =
            file_request::file_asr_timeout(AsrProviderType::Qwen, Some(duration_ms as u64));
        let task = async {
            let data = runtime::blocking(move || encode(audio)).await?;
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
                        .unwrap_or_else(|| tr("没有检测到语音，请重试").into());
                    return Some(Event::Failed(id, message));
                };
                let notice = if failure.is_ok() {
                    tr("Qwen 精修未识别到有效语音，已保留实时结果。")
                } else {
                    tr("Qwen 精修失败，已保留实时结果")
                };
                trace::mark(id, "refine_kept_realtime");
                (text, realtime_model, Some(notice))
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
