//! One capture at a time. The hook sees only a generation number; the UI
//! cancels by request ID, so neither a late release nor an old page can
//! finish a newer recording.

use super::HotkeyConfiguration;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Mutex,
};
use std::time::Duration;
use tokio::sync::oneshot;

#[derive(Default)]
pub(super) struct Recorder {
    active: AtomicU64,
    pending: Mutex<Option<Pending>>,
}

struct Pending {
    request_id: Option<String>,
    reply: oneshot::Sender<HotkeyConfiguration>,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum HotkeyError {
    #[error("Timed out waiting for hotkey input")]
    Timeout,
    #[error("Already recording a hotkey")]
    Busy,
}

// Also release the hook if the command future is dropped before its deadline.
struct Capture<'a>(&'a Recorder, u64);

impl Drop for Capture<'_> {
    fn drop(&mut self) {
        self.0.take(self.1);
    }
}

impl Recorder {
    pub(super) fn active(&self) -> u64 {
        self.active.load(Ordering::SeqCst)
    }

    pub(super) async fn record(
        &self,
        request_id: Option<String>,
        timeout: Duration,
    ) -> Result<Option<HotkeyConfiguration>, HotkeyError> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let (reply, received) = oneshot::channel();
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        {
            let mut pending = self.pending.lock().unwrap();
            if pending.is_some() {
                return Err(HotkeyError::Busy);
            }
            *pending = Some(Pending { request_id, reply });
            self.active.store(id, Ordering::SeqCst);
        }
        let _capture = Capture(self, id);
        // Cancellation drops only this request's sender.
        let result = tokio::time::timeout(timeout, received)
            .await
            .map_err(|_| HotkeyError::Timeout)?;
        Ok(result.ok())
    }

    fn take(&self, id: u64) -> Option<Pending> {
        let mut pending = self.pending.lock().unwrap();
        if self.active() != id {
            return None;
        }
        self.active.store(0, Ordering::SeqCst);
        pending.take()
    }

    pub(super) fn complete(&self, id: u64, config: HotkeyConfiguration) {
        if let Some(pending) = self.take(id) {
            let _ = pending.reply.send(config);
        }
    }

    pub(super) fn cancel(&self, request_id: &str) {
        let mut pending = self.pending.lock().unwrap();
        if pending.as_ref().and_then(|p| p.request_id.as_deref()) == Some(request_id) {
            self.active.store(0, Ordering::SeqCst);
            pending.take();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::task::JoinHandle;

    const LIMIT: Duration = Duration::from_secs(15);

    async fn start(
        recorder: &Arc<Recorder>,
        request: &'static str,
    ) -> JoinHandle<Result<Option<HotkeyConfiguration>, HotkeyError>> {
        let owner = recorder.clone();
        let task = tokio::spawn(async move { owner.record(Some(request.into()), LIMIT).await });
        tokio::task::yield_now().await;
        assert_ne!(recorder.active(), 0);
        task
    }

    #[tokio::test(start_paused = true)]
    async fn cancellation_and_late_events_cannot_replace_the_next_binding() {
        let recorder = Arc::new(Recorder::default());
        let first = start(&recorder, "input").await;
        let old = recorder.active();
        assert_eq!(recorder.record(None, LIMIT).await, Err(HotkeyError::Busy));
        assert_eq!(recorder.active(), old);
        recorder.cancel("input");
        assert_eq!(recorder.active(), 0);
        let next = start(&recorder, "reading").await;
        assert_eq!(first.await.unwrap(), Ok(None));
        let current = recorder.active();
        recorder.cancel("input");
        recorder.complete(old, HotkeyConfiguration::default_primary());
        assert_eq!(recorder.active(), current);
        let chord = HotkeyConfiguration::default_read_selection();
        recorder.complete(current, chord.clone());
        assert_eq!(next.await.unwrap(), Ok(Some(chord)));
        assert_eq!(recorder.active(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn deadline_and_dropped_command_both_resume_the_hook() {
        let recorder = Arc::new(Recorder::default());
        let task = start(&recorder, "summary").await;
        tokio::time::advance(LIMIT - Duration::from_millis(1)).await;
        assert!(!task.is_finished());
        assert_ne!(recorder.active(), 0);
        tokio::time::advance(Duration::from_millis(1)).await;
        assert_eq!(task.await.unwrap(), Err(HotkeyError::Timeout));
        assert_eq!(recorder.active(), 0);

        let retry = start(&recorder, "translate").await;
        retry.abort();
        assert!(retry.await.unwrap_err().is_cancelled());
        assert_eq!(recorder.active(), 0);
    }
}
