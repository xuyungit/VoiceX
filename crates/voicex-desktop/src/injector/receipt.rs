use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::InjectorError;

/// A successful dispatch only confirms system input calls, not text insertion.
#[derive(Debug, PartialEq, Eq)]
pub enum DispatchOutcome {
    CommandsPosted,
    CancelledBeforeDispatch,
    PartialOrUncertain,
    Failed { code: &'static str },
}

/// The app resolved by the existing per-app injection configuration lookup.
/// This is not, by itself, proof of the control that received input.
#[derive(Debug, Clone)]
pub struct ResolvedApp {
    pub process_id: u32,
    pub app_name: Option<String>,
    pub remote_bridge: bool,
    pub target_app: Option<crate::foreground_app::TargetAppIdentity>,
}

impl ResolvedApp {
    fn is_local_destination(&self) -> bool {
        !self.remote_bridge && self.process_id != 0 && self.process_id != std::process::id()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct AttemptIdentity {
    pub session_id: uuid::Uuid,
    pub record_id: uuid::Uuid,
    pub injection_epoch: u64,
}

#[derive(Debug)]
pub struct InjectionReceipt {
    pub session_id: uuid::Uuid,
    pub record_id: uuid::Uuid,
    pub injection_id: uuid::Uuid,
    pub injection_epoch: u64,
    pub outcome: DispatchOutcome,
    pub dispatch_started_at: Option<Instant>,
    pub dispatch_finished_at: Option<Instant>,
    pub resolved_app: Option<ResolvedApp>,
}

#[derive(Default)]
struct Progress {
    started: Option<Instant>,
    finished: Option<Instant>,
    resolved_app: Option<ResolvedApp>,
}

#[derive(Clone)]
pub(super) struct DispatchTracker {
    pub(super) injection_id: uuid::Uuid,
    identity: AttemptIdentity,
    progress: Arc<Mutex<Progress>>,
}

impl DispatchTracker {
    pub(super) fn new(identity: AttemptIdentity) -> Self {
        Self {
            injection_id: uuid::Uuid::new_v4(),
            identity,
            progress: Arc::new(Mutex::new(Progress::default())),
        }
    }

    /// Mark entry, so the last stage is visible even while a native call blocks.
    pub(super) fn stage(&self, name: &'static str) {
        crate::input_host::injection_stage(self.identity.injection_epoch, name);
    }

    pub(super) fn resolved_app(&self, app: Option<ResolvedApp>) {
        self.progress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .resolved_app = app;
    }

    // A terminal can interpret an embedded LF as a command terminator.
    // Keep the existing paste policy there and on remote/unknown desktops.
    #[cfg(target_os = "macos")]
    pub(super) fn allows_local_typing(&self) -> bool {
        let progress = self.progress.lock().unwrap_or_else(|e| e.into_inner());
        progress
            .resolved_app
            .as_ref()
            .filter(|app| app.is_local_destination())
            .and_then(|app| app.target_app.as_ref())
            .is_some_and(|target| {
                !matches!(
                    target.app_key.as_str(),
                    "com.apple.terminal"
                        | "com.googlecode.iterm2"
                        | "fun.tw93.kaku"
                        | "com.mitchellh.ghostty"
                        | "com.github.wez.wezterm"
                        | "dev.warp.warp-stable"
                )
            })
    }

    /// A refused snapshot may switch to typing only for a known local
    /// destination, before even the first attempt to post an event.
    pub(super) fn undispatched_local_pid(&self) -> Option<u32> {
        let progress = self.progress.lock().unwrap_or_else(|e| e.into_inner());
        let app = progress.resolved_app.as_ref()?;
        (progress.started.is_none() && app.is_local_destination()).then_some(app.process_id)
    }

    /// Called immediately before a native input call: even a failed call can
    /// have posted part of its input, especially for compound Windows calls.
    pub(super) fn attempting_input(&self) {
        let mut progress = self.progress.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        progress.started.get_or_insert(now);
        progress.finished = Some(now);
    }

    pub(super) fn input_returned(&self) {
        self.progress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .finished = Some(Instant::now());
    }

    pub(super) fn finish(self, result: Result<(), InjectorError>) -> InjectionReceipt {
        let progress = self.progress.lock().unwrap_or_else(|e| e.into_inner());
        let outcome = match result {
            Ok(()) if progress.started.is_some() => DispatchOutcome::CommandsPosted,
            Ok(()) => DispatchOutcome::Failed {
                code: "no_input_dispatched",
            },
            Err(_) if progress.started.is_some() => DispatchOutcome::PartialOrUncertain,
            Err(InjectorError::Cancelled) => DispatchOutcome::CancelledBeforeDispatch,
            Err(error) => DispatchOutcome::Failed { code: error.code() },
        };
        InjectionReceipt {
            session_id: self.identity.session_id,
            record_id: self.identity.record_id,
            injection_id: self.injection_id,
            injection_epoch: self.identity.injection_epoch,
            outcome,
            dispatch_started_at: progress.started,
            dispatch_finished_at: progress.finished,
            resolved_app: progress.resolved_app.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(epoch: u64) -> AttemptIdentity {
        AttemptIdentity {
            session_id: uuid::Uuid::new_v4(),
            record_id: uuid::Uuid::new_v4(),
            injection_epoch: epoch,
        }
    }

    #[test]
    fn cancellation_and_errors_after_dispatch_are_never_reported_as_undispatched() {
        let tracker = DispatchTracker::new(identity(1));
        assert_eq!(
            tracker.finish(Err(InjectorError::Cancelled)).outcome,
            DispatchOutcome::CancelledBeforeDispatch
        );
        let tracker = DispatchTracker::new(identity(2));
        tracker.attempting_input();
        let receipt = tracker.finish(Err(InjectorError::Cancelled));
        assert_eq!(receipt.outcome, DispatchOutcome::PartialOrUncertain);
        assert!(receipt.dispatch_started_at <= receipt.dispatch_finished_at);
        let tracker = DispatchTracker::new(identity(3));
        tracker.attempting_input();
        assert_eq!(
            tracker
                .finish(Err(InjectorError::TypingError("native".into())))
                .outcome,
            DispatchOutcome::PartialOrUncertain
        );
    }

    #[test]
    fn successful_attempts_have_distinct_ids_and_require_an_input_call() {
        let tracker = DispatchTracker::new(identity(0));
        assert_eq!(
            tracker.finish(Ok(())).outcome,
            DispatchOutcome::Failed {
                code: "no_input_dispatched"
            }
        );
        let first = DispatchTracker::new(identity(7));
        first.attempting_input();
        let first = first.finish(Ok(()));
        let second = DispatchTracker::new(identity(7));
        second.attempting_input();
        let second = second.finish(Ok(()));
        assert_eq!(first.outcome, DispatchOutcome::CommandsPosted);
        assert_ne!(first.injection_id, second.injection_id);
        assert_eq!(first.injection_epoch, 7);
    }
}
