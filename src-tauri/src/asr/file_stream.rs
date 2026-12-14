//! Feed a prerecorded sample to a streaming recognizer and collect the final result.
use super::protocol::{AsrError, AsrEvent};
use std::{sync::Mutex, time::Duration};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub(crate) const PROBE_AUDIO: &[u8] = include_bytes!("../../provider-probe.ogg");
pub(crate) const PROBE_TIMEOUT_SECS: u64 = 90;
pub(crate) const DEFAULT_PACING_MS: u64 = 30;

/// 100ms of 16kHz mono i16 = 16000 * 2 * 0.1 = 3200 bytes
const CHUNK_BYTES: usize = 3200;

pub(crate) fn feed(
    pcm_data: Vec<u8>,
    pacing_ms: u64,
    feeder_cancel: CancellationToken,
) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel(32);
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
    rx
}

/// File streams report cumulative text. Keep only the last event at the
/// strongest level seen so far, including when that event has empty text.
#[derive(Default)]
pub(crate) struct FileTranscript {
    best: Mutex<Option<AsrEvent>>,
}

impl FileTranscript {
    pub(crate) fn record(&self, event: AsrEvent) {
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

    pub(crate) fn finish(
        &self,
        cancel: &CancellationToken,
        result: Result<(), AsrError>,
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
