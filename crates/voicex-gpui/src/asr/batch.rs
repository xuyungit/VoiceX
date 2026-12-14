//! The device is already closed here. Only the originating dictation session
//! can accept the result and proceed to correction or delivery.
use super::{
    AsrFailure, AsrProviderType, Mode, Preferences, file_request, qwen_batch::QwenBatchConfig,
};
use crate::{Bus, Event, runtime, trace};
use voicex_core::{
    local_asr::{Audio, Cancel},
    settings::AppSettings,
};

#[path = "../../../../src-tauri/src/audio/wav.rs"]
#[allow(dead_code)]
mod wav;

pub(super) fn config(s: &AppSettings) -> QwenBatchConfig {
    QwenBatchConfig {
        qwen_batch_model: s.qwen_asr_batch_model.clone(),
        qwen_ws_url: s.qwen_asr_ws_url.clone(),
        qwen_workspace_id: s.qwen_asr_workspace_id.clone(),
        qwen_api_key: s.qwen_asr_api_key.clone(),
        qwen_language: s.qwen_asr_language.clone(),
        qwen_vocabulary_id: super::vocabulary(s),
        qwen_hotword_weight: s.qwen_asr_hotword_weight,
        hotwords: super::words(s),
    }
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
    config
        .transcribe(&reqwest::Client::new(), filename, mime, bytes)
        .await
        .map_err(|err| AsrFailure::from_error(AsrProviderType::Qwen, &err).display_message)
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
            let _ = bus.try_send(Event::Failed(self.id, "无法读取识别配置".into()));
            return;
        };
        let prefs = Preferences::from(s);
        if prefs.route != self.route || self.route.refine() != self.realtime.is_some() {
            let _ = bus.try_send(Event::Failed(self.id, "识别设置已改变，请重新听写".into()));
            return;
        }
        match self.route {
            Route::Volcengine(super::AsrPipelineMode::Batch) => {
                let config = super::Realtime::new(s, db);
                runtime::spawn(async move {
                    if let Some(event) = self.run_volcengine(config).await {
                        let _ = bus.try_send(event);
                    }
                });
                return;
            }
            Route::Qwen(Mode::Batch | Mode::Refine) if prefs.has_key => {}
            _ => {
                let _ = bus.try_send(Event::Failed(self.id, "请检查批处理配置和凭证".into()));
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

    // The nostream endpoint still consumes a paced PCM WebSocket stream.
    // Build it only after the device has been released. No audio file is needed.
    pub(super) async fn run_volcengine(self, config: super::Realtime) -> Option<Event> {
        let id = self.id;
        let duration_ms = self.audio.duration_ms();
        let limit = file_request::file_asr_timeout(config.provider(), Some(duration_ms as u64));
        let model = config.model().to_owned();
        let task = async {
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
            Ok(_) => Event::Failed(id, "没有检测到语音，请重试".into()),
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
            let data = encode(audio)?;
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
                        .unwrap_or_else(|| "没有检测到语音，请重试".into());
                    return Some(Event::Failed(id, message));
                };
                let notice = if failure.is_ok() {
                    "Qwen 精修未识别到有效语音，已保留实时结果。"
                } else {
                    "Qwen 精修失败，已保留实时结果"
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
