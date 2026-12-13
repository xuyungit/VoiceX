//! Lab adapter for the original Qwen realtime connection. No app handle,
//! audio device or database is held by the network task.
use crate::{Bus, Event, dictation::Job, runtime, trace};
use crossbeam_channel::Sender;
use tokio::sync::mpsc;
use tokio_util::sync::{CancellationToken, DropGuard};
use voicex_core::settings::AppSettings;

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
use protocol::AsrFailure;
use provider::AsrProviderType;
use qwen_client::{QwenRealtimeClient, QwenRealtimeConfig};

// This Lab entry is explicitly for the realtime protocol. Qwen Audio models
// need the other client and a workspace-scoped URL.
pub const MODEL: &str = "qwen3-asr-flash-realtime";
const ENDPOINT: &str = "wss://dashscope.aliyuncs.com/api-ws/v1/realtime";

#[derive(Clone, Copy)]
pub struct Preferences {
    pub online: bool,
    pub has_key: bool,
}
impl From<&AppSettings> for Preferences {
    fn from(s: &AppSettings) -> Self {
        Self {
            online: s.asr_provider_type == "qwen"
                && s.qwen_asr_recognition_mode == "realtime"
                && s.qwen_asr_model == MODEL
                && s.qwen_asr_ws_url == ENDPOINT,
            has_key: s.qwen_asr_ws_url == ENDPOINT && !s.qwen_asr_api_key.trim().is_empty(),
        }
    }
}

pub fn select(s: &mut AppSettings, key: Option<String>) -> Result<(), String> {
    let Some(key) = key else {
        s.asr_provider_type = "transcribe-local".into();
        return Ok(());
    };
    let key = key.trim();
    if key.is_empty() {
        if !Preferences::from(&*s).has_key {
            return Err("请填写百炼北京地域的 ASR API Key".into());
        }
    } else {
        if !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("识别 Key 中含有空格或非英文字符".into());
        }
        s.qwen_asr_api_key = key.into();
    }
    s.asr_provider_type = "qwen".into();
    s.qwen_asr_recognition_mode = "realtime".into();
    s.qwen_asr_ws_url = ENDPOINT.into();
    s.qwen_asr_model = MODEL.into();
    Ok(())
}

/// The UI owns cancellation until the server has finished, including the
/// gap after microphone release. New sessions never reuse this token.
pub struct Live {
    _cancel: DropGuard,
    pub duration_ms: Option<i64>,
}

pub struct Start {
    jobs: Sender<Job>,
    cancel: CancellationToken,
}

pub fn begin(jobs: Sender<Job>) -> (Live, Start) {
    let cancel = CancellationToken::new();
    (
        Live {
            _cancel: cancel.clone().drop_guard(),
            duration_ms: None,
        },
        Start { jobs, cancel },
    )
}

pub struct Feed {
    tx: mpsc::Sender<Vec<u8>>,
    chunker: chunker::AudioChunker,
    frames: i64,
    rate: u32,
}

impl Start {
    pub fn open(self, id: u64, rate: u32) -> anyhow::Result<Feed> {
        // At 100 ms per frame the queue bounds a slow connection to 5 s.
        let (tx, rx) = mpsc::channel(50);
        self.jobs.send(Job::Stream(Connection {
            id,
            rate,
            rx,
            cancel: self.cancel,
        }))?;
        Ok(Feed {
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
        bus.try_send(Event::StreamClosed(id, ms))
            .map_err(|_| anyhow::anyhow!("会话已退出"))
    }
}

pub struct Connection {
    id: u64,
    rate: u32,
    rx: mpsc::Receiver<Vec<u8>>,
    cancel: CancellationToken,
}

impl Connection {
    pub fn start(self, bus: Bus, settings: Option<&AppSettings>) {
        let Some(s) = settings.filter(|s| {
            let prefs = Preferences::from(*s);
            prefs.online && prefs.has_key
        }) else {
            let _ = bus.try_send(Event::Failed(self.id, "请先保存千问实时识别设置".into()));
            return;
        };
        let config = QwenRealtimeConfig {
            qwen_ws_url: ENDPOINT.into(),
            qwen_model: MODEL.into(),
            qwen_api_key: s.qwen_asr_api_key.clone(),
            qwen_language: s.qwen_asr_language.clone(),
            hotwords: Vec::new(),
            enable_diagnostics: false,
        };
        runtime::spawn(self.run(bus, config));
    }

    async fn run(self, bus: Bus, config: QwenRealtimeConfig) {
        let Self {
            id,
            rate,
            rx,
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
    fn sending_audio_requires_explicit_selection_and_a_dedicated_key() {
        let mut s = AppSettings {
            llm_qwen_api_key: "llm-only".into(),
            ..Default::default()
        };
        assert!(!Preferences::from(&s).online);
        assert!(select(&mut s, Some(String::new())).is_err());
        select(&mut s, Some("asr-only".into())).unwrap();
        assert!(Preferences::from(&s).online);
        select(&mut s, None).unwrap();
        assert!(!Preferences::from(&s).online);
        select(&mut s, Some(String::new())).unwrap();
        assert_eq!(s.qwen_asr_api_key, "asr-only");
        assert_eq!(s.llm_qwen_api_key, "llm-only");
        s.qwen_asr_ws_url = "wss://other.invalid".into();
        assert!(!Preferences::from(&s).online);
        assert!(select(&mut s, Some(String::new())).is_err());
    }
}

#[cfg(all(test, feature = "stream-integration"))]
mod loopback;
