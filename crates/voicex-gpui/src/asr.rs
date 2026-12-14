//! Lab adapter for Qwen realtime and short-audio recognition. No app handle,
//! audio device or database is held by the network task.
use crate::{Bus, Event, dictation::Job, runtime, trace};
use crossbeam_channel::Sender;
use tokio::sync::mpsc;
use tokio_util::sync::{CancellationToken, DropGuard};
use voicex_core::{local_asr::Audio, settings::AppSettings};
pub mod batch;
pub(crate) use qwen_batch::qwen_audio_flash_batch_model as needs_workspace;

#[allow(dead_code)]
#[path = "../../../src-tauri/src/audio/chunker.rs"]
mod chunker;
#[allow(dead_code)]
#[path = "../../../src-tauri/src/asr/pcm.rs"]
mod pcm;
#[allow(dead_code)]
#[path = "../../../src-tauri/src/asr/protocol.rs"]
mod protocol;
#[path = "../../../src-tauri/src/asr/provider.rs"]
mod provider;
#[path = "../../../src-tauri/src/asr/qwen_client.rs"]
mod qwen_client;
#[path = "../../../src-tauri/src/asr/transcript_accumulator.rs"]
mod transcript_accumulator;
pub use protocol::AsrEvent;
use protocol::{AsrError, AsrFailure};
#[path = "../../../src-tauri/src/asr/file_request.rs"]
mod file_request;
#[allow(dead_code)]
mod models {
    include!("../../../src-tauri/src/asr/model_catalog.rs");

    pub fn batch_models() -> impl Iterator<Item = &'static str> {
        catalog()
            .models
            .iter()
            .filter(|m| m.provider == "qwen" && m.modes.iter().any(|mode| mode == "batch"))
            .map(|m| m.id.as_str())
    }
}
pub use models::batch_models;
#[path = "../../../src-tauri/src/asr/qwen_batch.rs"]
mod qwen_batch;
#[path = "../../../src-tauri/src/asr/qwen_options.rs"]
mod qwen_options;

use provider::AsrProviderType;
use qwen_client::{QwenRealtimeClient, QwenRealtimeConfig};

// This Lab entry is explicitly for the realtime protocol. Qwen Audio models
// need the other client and a workspace-scoped URL.
pub const MODEL: &str = "qwen3-asr-flash-realtime";
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Region {
    #[default]
    Beijing,
    Singapore,
}
impl Region {
    pub const ALL: [Self; 2] = [Self::Beijing, Self::Singapore];

    pub fn title(self) -> &'static str {
        match self {
            Self::Beijing => "中国内地（北京）",
            Self::Singapore => "国际（新加坡）",
        }
    }
    fn url(self) -> &'static str {
        match self {
            Self::Beijing => "wss://dashscope.aliyuncs.com/api-ws/v1/realtime",
            Self::Singapore => "wss://dashscope-intl.aliyuncs.com/api-ws/v1/realtime",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Mode {
    #[default]
    Realtime,
    Refine,
    Batch,
}
impl Mode {
    pub fn title(self) -> &'static str {
        match self {
            Self::Realtime => "千问实时",
            Self::Refine => "千问实时 + 精修",
            Self::Batch => "千问批处理",
        }
    }
}
pub struct Preferences {
    pub mode: Mode,
    pub batch_model: String,
    pub workspace: String,
    pub online: bool,
    pub has_key: bool,
    pub region: Region,
    pub language: String,
}
impl From<&AppSettings> for Preferences {
    fn from(s: &AppSettings) -> Self {
        let region = Region::ALL
            .into_iter()
            .find(|r| r.url() == s.qwen_asr_ws_url);
        let batch = s.qwen_asr_recognition_mode == "batch";
        Self {
            mode: if batch {
                Mode::Batch
            } else if s.qwen_asr_post_recording_refine {
                Mode::Refine
            } else {
                Mode::Realtime
            },
            batch_model: s.qwen_asr_batch_model.clone(),
            workspace: s.qwen_asr_workspace_id.clone(),
            online: s.asr_provider_type == "qwen"
                && (batch
                    || (s.qwen_asr_recognition_mode == "realtime" && s.qwen_asr_model == MODEL))
                && region.is_some(),
            has_key: region.is_some() && !s.qwen_asr_api_key.trim().is_empty(),
            region: region.unwrap_or_default(),
            language: s.qwen_asr_language.clone(),
        }
    }
}

impl Preferences {
    pub fn streaming(&self) -> bool {
        self.online && self.mode != Mode::Batch
    }
}
#[derive(Clone, Default)]
pub struct Qwen {
    pub mode: Mode,
    pub batch_model: String,
    pub workspace: String,
    pub region: Region,
    pub language: String,
    pub key: String,
}
pub fn select(s: &mut AppSettings, change: Option<Qwen>) -> Result<(), String> {
    let Some(change) = change else {
        s.asr_provider_type = "transcribe-local".into();
        return Ok(());
    };
    let workspace = change.workspace.trim();
    if change.mode != Mode::Realtime {
        if !batch_models().any(|model| model == change.batch_model) {
            return Err("请选择千问批处理模型".into());
        }
        if needs_workspace(&change.batch_model) {
            let url = qwen_options::qwen_endpoint(change.region.url()).expect("built-in region");
            qwen_options::qwen_host(&url, Some(workspace))
                .map_err(|_| "请填写百炼 Workspace ID，只能包含英文、数字和连字符")?;
        }
    }
    let key = change.key.trim();
    if key.is_empty() {
        if s.qwen_asr_ws_url != change.region.url() || s.qwen_asr_api_key.trim().is_empty() {
            return Err(format!("请填写百炼{}的 ASR API Key", change.region.title()));
        }
    } else {
        if !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("识别 Key 中含有空格或非英文字符".into());
        }
        s.qwen_asr_api_key = key.into();
    }
    s.asr_provider_type = "qwen".into();
    s.qwen_asr_recognition_mode = if change.mode == Mode::Batch {
        "batch"
    } else {
        "realtime"
    }
    .into();
    s.qwen_asr_post_recording_refine = change.mode == Mode::Refine;
    if !change.batch_model.is_empty() {
        s.qwen_asr_batch_model = change.batch_model;
        s.qwen_asr_workspace_id = workspace.into();
    }
    s.qwen_asr_ws_url = change.region.url().into();
    s.qwen_asr_language = change.language.trim().into();
    s.qwen_asr_model = MODEL.into();
    Ok(())
}

/// The UI owns cancellation until the server has finished, including the
/// gap after microphone release. New sessions never reuse this token.
pub struct Live {
    _cancel: DropGuard,
    pub closed: Option<(i64, Option<Audio>)>,
}

pub struct Start {
    refine: bool,
    jobs: Sender<Job>,
    cancel: CancellationToken,
}

pub fn begin(jobs: Sender<Job>, refine: bool) -> (Live, Start) {
    let cancel = CancellationToken::new();
    (
        Live {
            _cancel: cancel.clone().drop_guard(),
            closed: None,
        },
        Start {
            jobs,
            cancel,
            refine,
        },
    )
}

pub struct Feed {
    recording: Option<Audio>,
    tx: mpsc::Sender<Vec<u8>>,
    chunker: chunker::AudioChunker,
    frames: i64,
    rate: u32,
}

impl Start {
    pub fn open(self, id: u64, rate: u32) -> anyhow::Result<Feed> {
        // At 100 ms per frame the queue bounds a slow connection to 5 s.
        let (tx, rx) = mpsc::channel(50);
        let recording = self.refine.then(|| Audio::new(rate)).transpose()?;
        self.jobs.send(Job::Stream(Connection {
            refine: self.refine,
            id,
            rate,
            rx,
            cancel: self.cancel,
        }))?;
        Ok(Feed {
            recording,
            tx,
            rate,
            chunker: chunker::AudioChunker::mono_pcm16(rate, 100),
            frames: 0,
        })
    }
}

impl Feed {
    fn send(&self, bytes: Vec<u8>) -> anyhow::Result<()> {
        match self.tx.try_send(bytes) {
            Ok(()) => Ok(()),
            Err(mpsc::error::TrySendError::Full(_)) => {
                anyhow::bail!("千问连接过慢，已停止录音，请重试")
            }
            // A server error is already on the way to the UI. Preserve its reason.
            Err(mpsc::error::TrySendError::Closed(_)) => Ok(()),
        }
    }
    pub fn append(&mut self, pcm: &[i16]) -> anyhow::Result<()> {
        if let Some(recording) = &mut self.recording {
            recording.append(pcm)?;
        }
        let bytes: Vec<_> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
        self.frames += pcm.len() as i64;
        for frame in self.chunker.append(&bytes) {
            self.send(frame)?;
        }
        Ok(())
    }
    pub fn finish(mut self, id: u64, bus: &Bus) -> anyhow::Result<()> {
        if let Some(tail) = self.chunker.flush() {
            self.send(tail)?;
        }
        // Publish microphone release BEFORE dropping tx, which lets the
        // writer send session.finish and the reader publish StreamDone.
        let ms = self.frames * 1000 / i64::from(self.rate);
        bus.try_send(Event::StreamClosed(id, ms, self.recording))
            .map_err(|_| anyhow::anyhow!("会话已退出"))
    }
}

pub struct Connection {
    refine: bool,
    id: u64,
    rate: u32,
    rx: mpsc::Receiver<Vec<u8>>,
    cancel: CancellationToken,
}

#[path = "../../../src-tauri/src/asr/file_stream.rs"]
mod file_stream;
mod sample;
pub use sample::Sample;

fn realtime_config(s: &AppSettings) -> QwenRealtimeConfig {
    QwenRealtimeConfig {
        qwen_ws_url: s.qwen_asr_ws_url.clone(),
        qwen_model: MODEL.into(),
        qwen_api_key: s.qwen_asr_api_key.clone(),
        qwen_language: s.qwen_asr_language.clone(),
        hotwords: Vec::new(),
        enable_diagnostics: false,
    }
}

impl Connection {
    pub fn start(self, bus: Bus, settings: Option<&AppSettings>) {
        let Some(s) = settings.filter(|s| {
            let prefs = Preferences::from(*s);
            prefs.streaming() && prefs.has_key && self.refine == (prefs.mode == Mode::Refine)
        }) else {
            let _ = bus.try_send(Event::Failed(self.id, "请先保存千问实时识别设置".into()));
            return;
        };
        let config = realtime_config(s);
        runtime::spawn(self.run(bus, config));
    }

    async fn run(self, bus: Bus, config: QwenRealtimeConfig) {
        let Self {
            id,
            rate,
            rx,
            refine,
            cancel,
        } = self;
        if cancel.is_cancelled() {
            return;
        }
        let mut first = true;
        let mut final_text = None;
        let client = QwenRealtimeClient::new(config);
        let result = client
            .stream_session(rate, 1, rx, cancel.clone(), Vec::new(), |event| {
                if first {
                    trace::mark(id, "first_transcript");
                    first = false;
                }
                final_text = event.is_final.then(|| event.text.clone());
                let _ = bus.try_send(Event::Transcript(id, event));
            })
            .await;
        if cancel.is_cancelled() {
            return;
        }
        let event = match (result, final_text) {
            (Ok(()), Some(text)) if !text.trim().is_empty() => Event::StreamDone(id, text),
            (Ok(()), _) if refine => Event::StreamDone(id, String::new()),
            (Ok(()), _) => Event::Failed(id, "没有检测到语音，请重试".into()),
            (Err(err), _) => {
                let failure = AsrFailure::from_error(AsrProviderType::Qwen, &err);
                trace::mark(
                    id,
                    format!("stream_failure {:?} {:?}", failure.phase, failure.kind),
                );
                Event::Failed(id, failure.display_message)
            }
        };
        let _ = bus.try_send(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_models_are_scoped_to_their_workspace_and_realtime_is_opt_in() {
        let mut s = AppSettings::default();
        let mut change = Qwen {
            mode: Mode::Batch,
            key: "fixture".into(),
            batch_model: s.qwen_asr_batch_model.clone(),
            ..Default::default()
        };
        select(&mut s, Some(change.clone())).unwrap();
        let prefs = Preferences::from(&s);
        assert!(prefs.online && !prefs.streaming());
        assert!(!s.qwen_asr_post_recording_refine);
        change.mode = Mode::Refine;
        change.batch_model = MODEL.into();
        assert!(select(&mut s, Some(change.clone())).is_err());
        change.batch_model = "qwen-audio-3.1-asr-flash".into();
        for bad in ["", "not/a/host"] {
            change.workspace = bad.into();
            assert!(select(&mut s, Some(change.clone())).is_err());
            assert_eq!(Preferences::from(&s).mode, Mode::Batch);
        }
        change.workspace = " test-space ".into();
        change.key.clear();
        select(&mut s, Some(change)).unwrap();
        let prefs = Preferences::from(&s);
        assert!(prefs.streaming() && prefs.mode == Mode::Refine);
        assert!(
            batch::config(&s)
                .endpoint()
                .unwrap()
                .starts_with("https://test-space.cn-beijing.maas.aliyuncs.com/")
        );
        assert_eq!(s.qwen_asr_api_key, "fixture");
    }
    #[test]
    fn sending_audio_requires_explicit_selection_and_a_dedicated_key() {
        let beijing = |key: &str| {
            Some(Qwen {
                region: Region::Beijing,
                language: String::new(),
                key: key.into(),
                ..Default::default()
            })
        };
        let mut s = AppSettings {
            llm_qwen_api_key: "llm-only".into(),
            ..Default::default()
        };
        assert!(!Preferences::from(&s).online);
        assert!(select(&mut s, beijing("")).is_err());
        select(&mut s, beijing("asr-only")).unwrap();
        assert!(Preferences::from(&s).online);
        select(&mut s, None).unwrap();
        assert!(!Preferences::from(&s).online);
        select(&mut s, beijing("")).unwrap();
        assert_eq!(s.qwen_asr_api_key, "asr-only");
        assert_eq!(s.llm_qwen_api_key, "llm-only");
        let singapore = |key: &str| {
            Some(Qwen {
                region: Region::Singapore,
                language: " en ".into(),
                key: key.into(),
                ..Default::default()
            })
        };
        assert!(select(&mut s, singapore("")).is_err());
        assert_eq!(s.qwen_asr_ws_url, Region::Beijing.url());
        select(&mut s, singapore("sg")).unwrap();
        select(&mut s, None).unwrap();
        select(&mut s, singapore("")).unwrap();
        let saved = Preferences::from(&s);
        assert_eq!(saved.region, Region::Singapore);
        assert_eq!(saved.language, "en");
        assert_eq!(s.qwen_asr_api_key, "sg");
        assert!(saved.online && saved.has_key);
        s.qwen_asr_ws_url = "wss://other.invalid".into();
        assert!(!Preferences::from(&s).online);
        assert!(select(&mut s, beijing("")).is_err());
    }
}

#[cfg(all(test, feature = "stream-integration"))]
mod loopback;
