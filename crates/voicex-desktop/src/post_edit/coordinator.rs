//! Opt-in observation with separately consented local text-pair storage.
use super::diagnostics::{self, Reason, Status};
use super::observation::{
    EndReason, Observation, ObservationResult, ObservationStatus, SampleError,
};
use super::platform::{
    COMPOSITION_FINALIZED, CONTROL, DESTROYED, FOCUS_CHANGED, ObserverWorker, OwnedSnapshot,
    ReadError, TEXT_CHANGED,
};
use super::range::{RangeTracker, Snapshot};
use crate::injector::{DispatchOutcome, InjectionReceipt};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
const READ_TIMEOUT: Duration = Duration::from_millis(300);
const DEBOUNCE_FOR: Duration = Duration::from_millis(150);
const FAST_RETRIES: usize = 2;

type Stop = Arc<Mutex<Option<EndReason>>>;
struct Coordinator {
    worker: Arc<ObserverWorker>,
    active: Mutex<Option<(u64, Stop)>>,
}
static COORDINATOR: Mutex<Option<Arc<Coordinator>>> = Mutex::new(None);
static ATTEMPT: AtomicU64 = AtomicU64::new(0);
fn coordinator() -> Option<Arc<Coordinator>> {
    let mut slot = COORDINATOR.lock().unwrap();
    if !diagnostics::enabled() {
        return None;
    }
    if let Some(c) = slot.as_ref() {
        return Some(c.clone());
    }
    // Permission may be granted while the application is running. Cache
    // only a successfully started observer.
    let worker = ObserverWorker::start()
        .map_err(|error| {
            log::warn!("Post-edit worker could not start: {error}");
        })
        .ok()?;
    let coordinator = Arc::new(Coordinator {
        worker: Arc::new(worker),
        active: Mutex::new(None),
    });
    *slot = Some(coordinator.clone());
    Some(coordinator)
}
fn existing() -> Option<Arc<Coordinator>> {
    if !diagnostics::enabled() {
        return None;
    }
    COORDINATOR.lock().unwrap().clone()
}
/// Explicit session cancellation discards in-flight results and text pairs.
pub fn cancel() {
    // Drop the worker's last sender on opt-out. An in-flight native call
    // finishes on its own thread, without blocking the settings UI.
    let coordinator = if diagnostics::enabled() {
        existing()
    } else {
        COORDINATOR.lock().unwrap().take()
    };
    if let Some(c) = coordinator {
        c.invalidate(EndReason::SessionCancelled);
    }
    ATTEMPT.fetch_add(1, Ordering::SeqCst);
    diagnostics::boundary(Reason::SessionCancelled);
}
/// The host's main window took focus. A target app can keep reporting its
/// last focused element even while inactive. Finish on the worker without
/// reading a different control or overriding cancellation.
pub fn host_activated() {
    if let Some(c) = existing() {
        if let Some((generation, stop)) = c.active.lock().unwrap().as_ref() {
            stop.lock().unwrap().get_or_insert(EndReason::FocusLeft);
            c.worker.events.notify(*generation, CONTROL);
        }
    }
}

/// Recording starts immediately; only the observation thread attempts a final read.
pub fn next_recording() {
    if let Some(c) = existing() {
        if let Some((generation, stop)) = c.active.lock().unwrap().as_ref() {
            *stop.lock().unwrap() = Some(EndReason::NextRecording);
            c.worker.events.notify(*generation, CONTROL);
        }
    }
}
/// All injection entry points call this under their existing serialization lock,
/// before resolving/preparing the new target. No native call is awaited here.
pub fn dispatch_boundary() {
    if let Some(c) = existing() {
        let active = c.active.lock().unwrap().is_some();
        if active {
            c.invalidate(EndReason::NextInjection);
            ATTEMPT.fetch_add(1, Ordering::SeqCst);
            diagnostics::boundary(Reason::NextInjection);
        }
    }
}
pub fn begin_attempt() -> u64 {
    if !diagnostics::enabled() {
        return 0;
    }
    if let Some(c) = existing() {
        c.invalidate(EndReason::NextInjection);
    }
    let attempt = ATTEMPT.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
    diagnostics::publish(attempt, Status::Verifying, Reason::None, None, None);
    attempt
}
pub(super) fn attempt_is_current(attempt: u64) -> bool {
    ATTEMPT.load(Ordering::SeqCst) == attempt
}
pub fn skipped(attempt: u64, reason: Reason) {
    if diagnostics::enabled() {
        diagnostics::publish(attempt, Status::Skipped, reason, None, None);
    }
}

pub fn finish_dispatch(
    attempt: u64,
    receipt: InjectionReceipt,
    injected: String,
    pending: Option<Pending>,
) {
    if receipt.outcome != DispatchOutcome::CommandsPosted {
        skipped(attempt, Reason::DispatchFailed);
        return;
    }
    if let Some(pending) = pending {
        pending.dispatched(receipt, injected);
    }
}
impl Coordinator {
    fn invalidate(&self, reason: EndReason) {
        let mut active = self.active.lock().unwrap();
        if let Some((_, stop)) = active.take() {
            let mut slot = stop.lock().unwrap();
            // If the previous dictation is already finishing for NextRecording,
            // cancelling the newly started recording must not discard the
            // previous dictation's confirmed edits.
            if !(reason == EndReason::SessionCancelled && *slot == Some(EndReason::NextRecording)) {
                *slot = Some(reason);
            }
        }
        self.worker.invalidate();
    }
    fn finished(&self, generation: u64) {
        let mut active = self.active.lock().unwrap();
        self.worker.invalidate_if_current(generation);
        if active.as_ref().is_some_and(|(id, _)| *id == generation) {
            *active = None;
        }
    }
}
pub struct Pending {
    coordinator: Arc<Coordinator>,
    generation: u64,
    attempt: u64,
    before: Option<mpsc::Receiver<Result<OwnedSnapshot, ReadError>>>,
    stop: Stop,
    handed_off: bool,
    capture_ticket: Option<super::records::CaptureTicket>,
}
impl Drop for Pending {
    fn drop(&mut self) {
        if !self.handed_off {
            self.coordinator.finished(self.generation);
        }
    }
}
pub fn prepare(attempt: u64, expected_pid: u32) -> Option<Pending> {
    if !diagnostics::enabled() {
        return None;
    }
    let Some(c) = coordinator() else {
        diagnostics::publish(attempt, Status::ReadFailed, Reason::NativeError, None, None);
        return None;
    };
    let stop = Arc::new(Mutex::new(None));
    let generation = {
        let mut active = c.active.lock().unwrap();
        if !diagnostics::enabled() || !attempt_is_current(attempt) {
            return None;
        }
        let generation = c.worker.invalidate();
        *active = Some((generation, Arc::clone(&stop)));
        generation
    };
    let (tx, rx) = mpsc::sync_channel(1);
    let worker = Arc::clone(&c.worker);
    if std::thread::Builder::new()
        .name("post-edit-preread".into())
        .spawn(move || {
            let _ = tx.try_send(worker.capture(generation, expected_pid, READ_TIMEOUT));
        })
        .is_err()
    {
        diagnostics::publish(attempt, Status::ReadFailed, Reason::NativeError, None, None);
        c.finished(generation);
        return None;
    }
    Some(Pending {
        coordinator: c,
        generation,
        attempt,
        before: Some(rx),
        stop,
        handed_off: false,
        capture_ticket: super::records::capture_ticket(),
    })
}
impl Pending {
    pub fn dispatched(self, receipt: InjectionReceipt, injected: String) {
        let _ = self.dispatched_with_schedule(
            receipt,
            injected,
            [
                Duration::from_secs(10),
                Duration::from_secs(30),
                Duration::from_secs(60),
            ],
        );
    }
    pub(super) fn dispatched_with_schedule(
        mut self,
        receipt: InjectionReceipt,
        injected: String,
        schedule: [Duration; 3],
    ) -> Option<std::thread::JoinHandle<Option<super::records::Record>>> {
        if !diagnostics::enabled() || !attempt_is_current(self.attempt) {
            return None;
        }
        let before = self.before.take()?;
        let c = Arc::clone(&self.coordinator);
        let (generation, attempt, stop) = (self.generation, self.attempt, Arc::clone(&self.stop));
        let capture_ticket = self.capture_ticket;
        match std::thread::Builder::new()
            .name("post-edit-session".into())
            .spawn(move || {
                let record = run(
                    &c.worker,
                    generation,
                    attempt,
                    before,
                    stop,
                    receipt,
                    injected,
                    schedule,
                    &SystemClock,
                );
                if let (Some(ticket), Some(record)) = (capture_ticket, record.as_ref()) {
                    if let Err(error) = super::records::save(ticket, record) {
                        log::error!("Could not save post-edit record: {error}");
                    }
                }
                c.finished(generation);
                record
            }) {
            Ok(handle) => {
                self.handed_off = true;
                Some(handle)
            }
            Err(error) => {
                log::warn!("Post-edit session could not start: {error}");
                diagnostics::publish(attempt, Status::ReadFailed, Reason::NativeError, None, None);
                None
            }
        }
    }
}
fn as_snapshot(s: &OwnedSnapshot) -> Snapshot<'_> {
    Snapshot {
        target: s.target,
        text: &s.text,
        selection_utf16: s.selection_utf16.clone(),
    }
}
fn current(worker: &ObserverWorker, generation: u64, attempt: u64) -> bool {
    diagnostics::enabled() && worker.is_current(generation) && attempt_is_current(attempt)
}
/// The caller never infers a timeout boundary by doing generation arithmetic.
fn error_generation(worker: &ObserverWorker, generation: u64, error: ReadError) -> Option<u64> {
    let boundary = match error {
        ReadError::TimedOut {
            invalidated_generation,
        } => invalidated_generation,
        _ => generation,
    };
    worker.is_current(boundary).then_some(boundary)
}

trait SessionClock {
    fn now(&self) -> Instant;
    fn wait(&self, events: &super::platform::EventSignal, generation: u64, timeout: Duration)
    -> u8;
}
struct SystemClock;
impl SessionClock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
    fn wait(
        &self,
        events: &super::platform::EventSignal,
        generation: u64,
        timeout: Duration,
    ) -> u8 {
        events.wait(generation, timeout)
    }
}

struct Baseline {
    observation: Observation,
    at: Instant,
    strategy: &'static str,
    evidence: &'static str,
    native_reads: usize,
    text_event_seen: bool,
}
struct BaselineFailure {
    status: Status,
    reason: Reason,
    code: Option<i32>,
    generation: u64,
}
impl BaselineFailure {
    fn new(generation: u64, reason: Reason) -> Self {
        Self {
            status: Status::BaselineUnavailable,
            reason,
            code: None,
            generation,
        }
    }
    fn read(worker: &ObserverWorker, generation: u64, error: ReadError) -> Self {
        let (status, reason, code) = error_details(error, false);
        Self {
            status,
            reason,
            code,
            generation: error_generation(worker, generation, error).unwrap_or(generation),
        }
    }
}

fn wait_until(
    worker: &ObserverWorker,
    generation: u64,
    stop: &Stop,
    deadline: Instant,
    wake_on_commit: bool,
    clock: &impl SessionClock,
) -> Option<u8> {
    let mut events = 0;
    while clock.now() < deadline && worker.is_current(generation) {
        if stop.lock().unwrap().is_some() {
            return None;
        }
        events |= clock.wait(
            &worker.events,
            generation,
            deadline.saturating_duration_since(clock.now()),
        );
        if events & DESTROYED != 0 {
            return None;
        }
        if wake_on_commit && events & COMPOSITION_FINALIZED != 0 {
            break;
        }
    }
    (worker.is_current(generation) && stop.lock().unwrap().is_none()).then_some(events)
}

fn establish_baseline(
    worker: &ObserverWorker,
    generation: u64,
    attempt: u64,
    before: mpsc::Receiver<Result<OwnedSnapshot, ReadError>>,
    stop: &Stop,
    receipt: &InjectionReceipt,
    injected: &str,
    clock: &impl SessionClock,
) -> Result<Baseline, BaselineFailure> {
    let (Some(started), Some(finished), Some(app)) = (
        receipt.dispatch_started_at,
        receipt.dispatch_finished_at,
        receipt.resolved_app.as_ref(),
    ) else {
        return Err(BaselineFailure::new(generation, Reason::TargetUnavailable));
    };
    let pre = match before.recv_timeout(READ_TIMEOUT) {
        Ok(Ok(snapshot)) => Some(snapshot),
        Ok(Err(
            ReadError::NoValue
            | ReadError::FieldCleared
            | ReadError::CompositionActive
            | ReadError::TooLarge
            | ReadError::WindowChanged,
        )) => None,
        Ok(Err(error)) => return Err(BaselineFailure::read(worker, generation, error)),
        Err(_) => {
            return Err(BaselineFailure {
                status: Status::ReadFailed,
                reason: Reason::ReadTimeout,
                code: None,
                generation,
            });
        }
    };
    if pre
        .as_ref()
        .is_some_and(|pre| pre.process_id != app.process_id)
    {
        return Err(BaselineFailure::new(generation, Reason::TargetChanged));
    }
    let verified_pre = pre.as_ref().is_some_and(|pre| pre.read_at <= started);
    let mut native_reads = 1;
    let mut text_event_seen = false;
    // Only an explicit ongoing composition on a retained target can
    // extend the initial window. Never recapture by PID during the extension.
    const NORMAL_END: u64 = 700;
    const IME_END: u64 = 3000;
    for delay in [120, 300, NORMAL_END, 1200, 2000, IME_END] {
        let events = wait_until(
            worker,
            generation,
            stop,
            finished + Duration::from_millis(delay),
            delay > NORMAL_END,
            clock,
        )
        .ok_or_else(|| BaselineFailure::new(generation, Reason::Interrupted))?;
        text_event_seen |= events & TEXT_CHANGED != 0;
        native_reads += 1;
        let read = if verified_pre {
            worker.read(generation, READ_TIMEOUT)
        } else if let Some(pre) = pre.as_ref() {
            worker.reframe_for_insertion(
                generation,
                pre.target,
                injected.encode_utf16().count(),
                READ_TIMEOUT,
            )
        } else {
            worker.capture_for_insertion(
                generation,
                app.process_id,
                injected.encode_utf16().count(),
                READ_TIMEOUT,
            )
        };
        let after = match read.and_then(|s| {
            if s.composition == super::platform::CompositionState::Active {
                Err(ReadError::CompositionActive)
            } else {
                Ok(s)
            }
        }) {
            Ok(snapshot) => snapshot,
            Err(ReadError::CompositionActive) if pre.is_some() && delay < IME_END => continue,
            Err(
                ReadError::NoValue
                | ReadError::FieldCleared
                | ReadError::CompositionActive
                | ReadError::WindowChanged,
            ) if delay < NORMAL_END => continue,
            Err(error) => return Err(BaselineFailure::read(worker, generation, error)),
        };
        if !current(worker, generation, attempt) {
            return Err(BaselineFailure::new(generation, Reason::Interrupted));
        }
        let tracker = if verified_pre {
            RangeTracker::from_before_after(
                &as_snapshot(pre.as_ref().unwrap()),
                &as_snapshot(&after),
                injected,
            )
        } else {
            RangeTracker::from_post_anchored(&as_snapshot(&after), injected)
        };
        if let Ok(tracker) = tracker {
            let evidence = match tracker.evidence {
                super::range::RangeEvidence::BeforeAfterVerified => "before_after_verified",
                _ => "post_anchored",
            };
            return Ok(Baseline {
                observation: Observation::new(generation, tracker, after.read_at),
                at: after.read_at,
                strategy: if after.event_driven {
                    "event_with_polling"
                } else {
                    "bounded_polling"
                },
                evidence,
                native_reads,
                text_event_seen,
            });
        }
        if delay >= NORMAL_END {
            break;
        }
    }
    Err(BaselineFailure::new(
        generation,
        Reason::BaselineTransformed,
    ))
}

struct Completion {
    result: ObservationResult,
    reason: Reason,
    code: Option<i32>,
    generation: u64,
}

/// Successful subscriptions do not prove that a provider delivers events.
/// Every control receives independent rereads, with a faster initial window.
fn poll_interval(elapsed: Duration, text_event_seen: bool) -> Duration {
    let seconds = if elapsed < Duration::from_secs(10) {
        1
    } else {
        2
    };
    // UIA rereads involve multiple cross-process calls. Only slow down
    // after delivery, never on the strength of registration alone.
    if cfg!(target_os = "windows") && text_event_seen {
        Duration::from_secs(seconds * 2)
    } else {
        Duration::from_secs(seconds)
    }
}
impl Completion {
    fn cached(observation: &Observation, generation: u64, end: EndReason) -> Self {
        let result = observation.progress(end);
        let reason = result_reason(&result);
        Self {
            result,
            reason,
            code: None,
            generation,
        }
    }
}

fn observe(
    worker: &ObserverWorker,
    generation: u64,
    attempt: u64,
    stop: &Stop,
    baseline: &mut Baseline,
    schedule: [Duration; 3],
    clock: &impl SessionClock,
) -> Completion {
    let observation = &mut baseline.observation;
    let end = baseline.at + schedule[2];
    let mut deadlines = vec![
        baseline.at + schedule[0],
        baseline.at + schedule[1],
        end.checked_sub(super::observation::STABLE_FOR + READ_TIMEOUT)
            .unwrap_or(baseline.at),
        end,
    ];
    deadlines.sort();
    deadlines.dedup();
    let mut checkpoint = 0;
    let mut last_read = baseline.at;
    let mut poll_due = last_read + poll_interval(Duration::ZERO, baseline.text_event_seen);
    let mut dirty_due: Option<Instant> = None;
    let mut settle_due: Option<Instant> = None;
    let mut unresolved_reads = 0;
    let mut settling_next_recording = false;
    let mut retried_next_recording_no_value = false;
    let mut awaiting_next_recording_retry = false;
    loop {
        let stop_reason = *stop.lock().unwrap();
        if !current(worker, generation, attempt) {
            return Completion::cached(
                observation,
                generation,
                stop_reason.unwrap_or(EndReason::Interrupted),
            );
        }
        if matches!(
            stop_reason,
            Some(
                EndReason::SessionCancelled
                    | EndReason::NextInjection
                    | EndReason::SettingsDisabled
                    | EndReason::DataCleared
            )
        ) {
            return Completion::cached(observation, generation, stop_reason.unwrap());
        }
        if stop_reason == Some(EndReason::FocusLeft) {
            return Completion {
                result: observation.finish(EndReason::FocusLeft),
                reason: Reason::FocusLeft,
                code: None,
                generation,
            };
        }
        let now = clock.now();
        let deadline = deadlines[checkpoint]
            .min(poll_due)
            .min(dirty_due.unwrap_or(end))
            .min(settle_due.unwrap_or(end));
        if (stop_reason.is_none()
            || (stop_reason == Some(EndReason::NextRecording)
                && (settling_next_recording || awaiting_next_recording_retry)))
            && now < deadline
        {
            let events = clock.wait(
                &worker.events,
                generation,
                deadline.saturating_duration_since(now),
            );
            if events & TEXT_CHANGED != 0 {
                baseline.text_event_seen = true;
                observation.text_changed();
                dirty_due.get_or_insert(clock.now().max(last_read + DEBOUNCE_FOR));
            }
            if events & DESTROYED != 0 {
                let mut done = Completion::cached(observation, generation, EndReason::FocusLeft);
                done.reason = Reason::ElementDestroyed;
                return done;
            }
            if events & FOCUS_CHANGED != 0 {
                // A leaf focus change can stay inside the same editor. The
                // native reader verifies normalized focus before reading text.
                dirty_due.get_or_insert(clock.now().max(last_read + DEBOUNCE_FOR));
            }
            continue;
        }
        awaiting_next_recording_retry = false;
        if baseline.native_reads >= super::observation::MAX_READS {
            return Completion::cached(observation, generation, EndReason::BudgetExceeded);
        }
        baseline.native_reads += 1;
        let read = worker.read(generation, READ_TIMEOUT);
        let stop_reason = *stop.lock().unwrap();
        if matches!(
            stop_reason,
            Some(
                EndReason::SessionCancelled
                    | EndReason::NextInjection
                    | EndReason::SettingsDisabled
                    | EndReason::DataCleared
            )
        ) {
            return Completion::cached(observation, generation, stop_reason.unwrap());
        }
        // A failed read also consumed a native call. Coalesce notifications
        // against that call, and share one retry budget across transient errors.
        let now = clock.now();
        last_read = read.as_ref().map_or(now, |s| s.read_at);
        poll_due = now.max(last_read)
            + poll_interval(
                last_read.saturating_duration_since(baseline.at),
                baseline.text_event_seen,
            );
        while checkpoint + 1 < deadlines.len() && deadlines[checkpoint] <= now {
            checkpoint += 1;
        }
        let mut retry = |final_read: bool| {
            unresolved_reads += 1;
            // Repeated ambiguity can otherwise spend the entire 60 s budget
            // in ~18 s. Native notifications still wake a backed-off session.
            dirty_due = (final_read || unresolved_reads <= FAST_RETRIES)
                .then_some(now.max(last_read) + DEBOUNCE_FOR);
            settle_due = None;
        };
        let snapshot = match read {
            Ok(snapshot) => snapshot,
            Err(ReadError::FieldCleared) => {
                return Completion::cached(observation, generation, EndReason::FieldCleared);
            }
            // Chromium editors briefly report no value while they re-render
            // after a keystroke; the next read is normal again. Like an active
            // IME or a shifted window, this leaves the input unresolved.
            Err(
                error @ (ReadError::CompositionActive
                | ReadError::WindowChanged
                | ReadError::NoValue),
            ) => {
                observation.unresolved_input();
                let can_retry_next_recording = stop_reason == Some(EndReason::NextRecording)
                    && error == ReadError::NoValue
                    && !retried_next_recording_no_value
                    && !settling_next_recording
                    && clock.now() + DEBOUNCE_FOR < end;
                if (stop_reason.is_some() && !can_retry_next_recording) || clock.now() >= end {
                    let mut done = Completion::cached(
                        observation,
                        generation,
                        stop_reason.unwrap_or(EndReason::Timeout),
                    );
                    done.reason = match error {
                        ReadError::WindowChanged => {
                            if done.result.confirmed.is_none() {
                                done.result.status = ObservationStatus::Ambiguous;
                            }
                            Reason::RangeAmbiguous
                        }
                        ReadError::NoValue => Reason::NoValue,
                        _ => Reason::CompositionActive,
                    };
                    return done;
                }
                if can_retry_next_recording {
                    retried_next_recording_no_value = true;
                    awaiting_next_recording_retry = true;
                }
                retry(can_retry_next_recording);
                continue;
            }
            Err(error) => {
                let end = match error {
                    ReadError::TargetChanged => EndReason::TargetChanged,
                    _ => EndReason::ReadFailed,
                };
                let mut done = Completion::cached(observation, generation, end);
                let (_, reason, code) = error_details(error, true);
                done.reason = reason;
                done.code = code;
                done.generation = error_generation(worker, generation, error).unwrap_or(generation);
                return done;
            }
        };
        if !current(worker, generation, attempt) {
            return Completion::cached(
                observation,
                generation,
                stop_reason.unwrap_or(EndReason::Interrupted),
            );
        }
        let sample = observation.sample_read(generation, &snapshot);
        let can_settle_next_recording = stop_reason == Some(EndReason::NextRecording)
            && !settling_next_recording
            && sample.is_ok()
            && !observation.is_stable()
            && last_read < end
            && clock.now() < end;
        let terminal = (stop_reason.is_some() && !can_settle_next_recording)
            || last_read >= end
            || clock.now() >= end;
        if let Err(error) = sample {
            let (reason, retryable) = match error {
                SampleError::CompositionActive => (Reason::CompositionActive, true),
                SampleError::Range(
                    super::range::RangeError::Ambiguous
                    | super::range::RangeError::InvalidSelection,
                ) => (Reason::RangeAmbiguous, true),
                SampleError::Range(super::range::RangeError::FieldCleared) => {
                    (Reason::FieldCleared, false)
                }
                SampleError::Range(super::range::RangeError::TargetChanged) => {
                    (Reason::TargetChanged, false)
                }
                SampleError::Range(super::range::RangeError::BudgetExceeded)
                | SampleError::ReadBudgetExceeded => (Reason::BudgetExceeded, false),
                _ => (Reason::Interrupted, false),
            };
            if retryable && !terminal {
                retry(false);
                continue;
            }
            let end_reason = match reason {
                Reason::FieldCleared => EndReason::FieldCleared,
                Reason::TargetChanged => EndReason::TargetChanged,
                Reason::BudgetExceeded => EndReason::BudgetExceeded,
                Reason::RangeAmbiguous => EndReason::RangeAmbiguous,
                _ => EndReason::ReadFailed,
            };
            let mut done = Completion::cached(observation, generation, end_reason);
            done.reason = reason;
            if retryable && done.result.confirmed.is_none() {
                done.result.status = ObservationStatus::Ambiguous;
            }
            return done;
        }
        if terminal {
            let result = observation.finish(stop_reason.unwrap_or(EndReason::Timeout));
            let reason = result_reason(&result);
            return Completion {
                result,
                reason,
                code: None,
                generation,
            };
        }
        if can_settle_next_recording {
            settling_next_recording = true;
        }
        unresolved_reads = 0;
        diagnostics::publish(
            attempt,
            Status::Observing,
            Reason::None,
            None,
            Some(observation.edits()),
        );
        diagnostics::context(
            attempt,
            baseline.strategy,
            baseline.evidence,
            last_read.saturating_duration_since(baseline.at).as_millis() as u64,
            observation.had_intermediate_changes(),
        );
        dirty_due = None;
        settle_due = (!observation.is_stable()).then(|| {
            observation
                .stable_at()
                .max(last_read + DEBOUNCE_FOR)
                .min(end)
        });
    }
}

fn run(
    worker: &ObserverWorker,
    generation: u64,
    attempt: u64,
    before: mpsc::Receiver<Result<OwnedSnapshot, ReadError>>,
    stop: Stop,
    receipt: InjectionReceipt,
    injected: String,
    schedule: [Duration; 3],
    clock: &impl SessionClock,
) -> Option<super::records::Record> {
    // A pre-read's own timeout must still be reported after its generation changed.
    if !diagnostics::enabled() || !attempt_is_current(attempt) {
        return None;
    }
    if receipt.outcome != DispatchOutcome::CommandsPosted {
        skipped(attempt, Reason::DispatchFailed);
        return None;
    }
    let Some(app) = receipt.resolved_app.as_ref() else {
        skipped(attempt, Reason::TargetUnavailable);
        return None;
    };
    if app.remote_bridge {
        skipped(attempt, Reason::RemoteTargetUnsupported);
        return None;
    }
    let mut baseline = match establish_baseline(
        worker, generation, attempt, before, &stop, &receipt, &injected, clock,
    ) {
        Ok(baseline) => baseline,
        Err(failure) => {
            log::info!(
                "Post-edit baseline unavailable: injection_id={}, pid={}, status={:?}, reason={:?}, native_code={:?}",
                receipt.injection_id,
                app.process_id,
                failure.status,
                failure.reason,
                failure.code
            );
            if worker.is_current(failure.generation) {
                diagnostics::publish(attempt, failure.status, failure.reason, failure.code, None);
            }
            return None;
        }
    };
    drop(injected);
    diagnostics::publish(attempt, Status::Observing, Reason::None, None, None);
    diagnostics::context(attempt, baseline.strategy, baseline.evidence, 0, false);
    let done = observe(
        worker,
        generation,
        attempt,
        &stop,
        &mut baseline,
        schedule,
        clock,
    );
    log::info!(
        "Post-edit observation ended: injection_id={}, pid={}, status={:?}, reason={:?}, native_code={:?}, reads={}, confirmed={}",
        receipt.injection_id,
        app.process_id,
        done.result.status,
        done.reason,
        done.code,
        baseline.native_reads,
        done.result.confirmed.is_some()
    );
    publish_result(
        worker,
        done.generation,
        attempt,
        baseline.at,
        baseline.strategy,
        baseline.evidence,
        &done.result,
        Some(done.reason),
        done.code,
    );
    record_for(
        &receipt,
        app,
        receipt.dispatch_finished_at.unwrap(),
        &baseline.observation,
        &done.result,
        done.reason,
        baseline.strategy,
        baseline.evidence,
    )
}

pub(super) fn record_for(
    receipt: &InjectionReceipt,
    app: &crate::injector::ResolvedApp,
    finished: Instant,
    observation: &Observation,
    result: &ObservationResult,
    reason: Reason,
    strategy: &str,
    evidence: &str,
) -> Option<super::records::Record> {
    use chrono::{Duration as WallDuration, SecondsFormat, Utc};
    // A cached snapshot is useful for diagnostics even if later input or a
    // draft boundary has revoked its eligibility for history and sync.
    if !observation.decision(result).accepts() {
        return None;
    }
    let original = observation.original_text();
    let confirmed = result.confirmed.as_ref()?;
    let edited = confirmed.text.as_str();
    let at = Utc::now() - WallDuration::from_std(finished.elapsed()).unwrap();
    let last =
        at + WallDuration::from_std(confirmed.read_at.saturating_duration_since(finished)).unwrap();
    Some(super::records::Record {
        id: receipt.injection_id.to_string(),
        record_id: receipt.record_id.to_string(),
        session_id: receipt.session_id.to_string(),
        timestamp: at.to_rfc3339_opts(SecondsFormat::Millis, true),
        last_observed_at: last.to_rfc3339_opts(SecondsFormat::Millis, true),
        app_name: app.app_name.clone(),
        original_text: original.into(),
        edited_text: edited.into(),
        complete: result.status == ObservationStatus::ObservedEdited,
        end_reason: serde_json::to_value(reason)
            .unwrap()
            .as_str()
            .unwrap()
            .into(),
        strategy: strategy.into(),
        range_evidence: evidence.into(),
        insertions: result.edits.map(|e| e.insertions),
        deletions: result.edits.map(|e| e.deletions),
        substitutions: result.edits.map(|e| e.substitutions),
        had_intermediate_changes: result.had_intermediate_changes,
        has_newer_unconfirmed_input: result.has_newer_unconfirmed_input,
        stable: true,
        composition: confirmed.composition,
        source: super::records::Source::Observed,
    })
}

fn publish_result(
    worker: &ObserverWorker,
    generation: u64,
    attempt: u64,
    baseline_at: Instant,
    strategy: &'static str,
    evidence: &'static str,
    result: &ObservationResult,
    reason: Option<Reason>,
    code: Option<i32>,
) {
    if !current(worker, generation, attempt) {
        return;
    }
    let status = match result.status {
        ObservationStatus::ObservedUnchanged => Status::ObservedUnchanged,
        ObservationStatus::ObservedEdited => Status::ObservedEdited,
        ObservationStatus::Ambiguous => Status::Ambiguous,
        ObservationStatus::ReadFailed => Status::ReadFailed,
        ObservationStatus::Partial => Status::Partial,
    };
    let reason = reason.unwrap_or_else(|| result_reason(result));
    diagnostics::publish(attempt, status, reason, code, result.edits);
    diagnostics::context(
        attempt,
        strategy,
        evidence,
        result
            .last_valid_at
            .unwrap_or(baseline_at)
            .saturating_duration_since(baseline_at)
            .as_millis() as u64,
        result.had_intermediate_changes,
    );
}
fn result_reason(result: &ObservationResult) -> Reason {
    if result.status == ObservationStatus::Ambiguous {
        return Reason::RangeAmbiguous;
    }
    match result.reason {
        EndReason::Timeout => Reason::Timeout,
        EndReason::FocusLeft => Reason::FocusLeft,
        EndReason::NextRecording => Reason::NextRecording,
        EndReason::NextInjection => Reason::NextInjection,
        EndReason::FieldCleared => Reason::FieldCleared,
        EndReason::TargetChanged => Reason::TargetChanged,
        EndReason::BudgetExceeded => Reason::BudgetExceeded,
        EndReason::RangeAmbiguous => Reason::RangeAmbiguous,
        EndReason::SessionCancelled => Reason::SessionCancelled,
        _ => Reason::Interrupted,
    }
}

fn error_details(error: ReadError, has_baseline: bool) -> (Status, Reason, Option<i32>) {
    let partial = if has_baseline {
        Status::Partial
    } else {
        Status::Skipped
    };
    match error {
        ReadError::SecureInput => (partial, Reason::SecureInput, None),
        ReadError::SecurityUnknown => (partial, Reason::SecurityUnknown, None),
        ReadError::Unsupported => (partial, Reason::UnsupportedControl, None),
        ReadError::PermissionDenied => (partial, Reason::PermissionDenied, None),
        ReadError::TargetChanged => (
            if has_baseline {
                Status::Partial
            } else {
                Status::BaselineUnavailable
            },
            Reason::TargetChanged,
            None,
        ),
        ReadError::NoValue => (
            if has_baseline {
                Status::Partial
            } else {
                Status::BaselineUnavailable
            },
            Reason::NoValue,
            None,
        ),
        ReadError::FieldCleared => (partial, Reason::FieldCleared, None),
        ReadError::TooLarge => (partial, Reason::TooLarge, None),
        ReadError::WindowChanged => (Status::Ambiguous, Reason::RangeAmbiguous, None),
        ReadError::CompositionActive => (partial, Reason::CompositionActive, None),
        ReadError::TimedOut { .. } | ReadError::WorkerBusy => (
            if has_baseline {
                Status::Partial
            } else {
                Status::ReadFailed
            },
            Reason::ReadTimeout,
            None,
        ),
        ReadError::Native(code) => (
            if has_baseline {
                Status::Partial
            } else {
                Status::ReadFailed
            },
            Reason::NativeError,
            Some(code),
        ),
        ReadError::StaleGeneration => (partial, Reason::Interrupted, None),
    }
}
#[cfg(test)]
pub(super) fn report_read_error(attempt: u64, error: ReadError, has_baseline: bool) {
    if error == ReadError::StaleGeneration {
        return;
    }
    let (status, reason, code) = error_details(error, has_baseline);
    diagnostics::publish(attempt, status, reason, code, None);
}

#[cfg(test)]
mod windows_browser;

#[cfg(test)]
mod tests {
    use super::super::platform::{CompositionState, EventSignal, Reader};
    use super::*;
    use std::collections::VecDeque;

    #[derive(Clone)]
    struct VirtualClock(Arc<Mutex<Instant>>);
    impl SessionClock for VirtualClock {
        fn now(&self) -> Instant {
            *self.0.lock().unwrap()
        }
        fn wait(&self, events: &EventSignal, generation: u64, timeout: Duration) -> u8 {
            let flags = events.wait(generation, Duration::ZERO);
            if flags == 0 {
                *self.0.lock().unwrap() += timeout;
            }
            flags
        }
    }
    #[derive(Clone, Copy)]
    enum Step {
        Text(&'static str),
        TextThenNotify(&'static str),
        TextThenFocus(&'static str),
        /// Text from a reader that cannot report composer resets.
        Undetected(&'static str),
        Reset,
        NoValue,
        Composing,
        ComposingThenCommit,
        WindowChanged,
        Cancel,
        Reinject,
        NextRecording(&'static str),
        NextRecordingNoValue,
    }
    struct ScriptedReader {
        clock: VirtualClock,
        steps: VecDeque<Step>,
        stop: Stop,
        events: Option<Arc<EventSignal>>,
        last: Option<Step>,
    }
    fn snapshot(text: &str, at: Instant) -> OwnedSnapshot {
        OwnedSnapshot {
            target: 1,
            process_id: 1,
            text: text.into(),
            selection_utf16: Some(text.encode_utf16().count()..text.encode_utf16().count()),
            read_at: at,
            event_driven: false,
            composition: CompositionState::Inactive,
            reset_detection: true,
        }
    }
    impl Reader for ScriptedReader {
        fn capture(&mut self, _: u64, _: u32, _: usize) -> Result<OwnedSnapshot, ReadError> {
            self.read(0)
        }
        fn read(&mut self, generation: u64) -> Result<OwnedSnapshot, ReadError> {
            let step = self
                .steps
                .pop_front()
                .or(self.last)
                .expect("initial field state");
            self.last = Some(match step {
                Step::TextThenNotify(text)
                | Step::TextThenFocus(text)
                | Step::NextRecording(text) => Step::Text(text),
                other => other,
            });
            match step {
                Step::Text(text) => Ok(snapshot(text, self.clock.now())),
                Step::TextThenNotify(text) => {
                    self.events
                        .as_ref()
                        .unwrap()
                        .notify(generation, TEXT_CHANGED);
                    Ok(snapshot(text, self.clock.now()))
                }
                Step::TextThenFocus(text) => {
                    self.events
                        .as_ref()
                        .unwrap()
                        .notify(generation, FOCUS_CHANGED);
                    Ok(snapshot(text, self.clock.now()))
                }
                Step::Undetected(text) => Ok(OwnedSnapshot {
                    reset_detection: false,
                    ..snapshot(text, self.clock.now())
                }),
                Step::Reset => Err(ReadError::FieldCleared),
                Step::NoValue => Err(ReadError::NoValue),
                Step::Composing => Err(ReadError::CompositionActive),
                Step::ComposingThenCommit => {
                    self.events
                        .as_ref()
                        .unwrap()
                        .notify(generation, COMPOSITION_FINALIZED | TEXT_CHANGED);
                    Err(ReadError::CompositionActive)
                }
                Step::WindowChanged => Err(ReadError::WindowChanged),
                Step::Cancel => {
                    *self.stop.lock().unwrap() = Some(EndReason::SessionCancelled);
                    cancel();
                    Err(ReadError::StaleGeneration)
                }
                Step::Reinject => {
                    *self.stop.lock().unwrap() = Some(EndReason::NextInjection);
                    ATTEMPT.fetch_add(1, Ordering::SeqCst);
                    Ok(snapshot("来自新听写的内容", self.clock.now()))
                }
                Step::NextRecording(text) => {
                    *self.stop.lock().unwrap() = Some(EndReason::NextRecording);
                    Ok(snapshot(text, self.clock.now()))
                }
                Step::NextRecordingNoValue => {
                    *self.stop.lock().unwrap() = Some(EndReason::NextRecording);
                    Err(ReadError::NoValue)
                }
            }
        }
        fn clear(&mut self) {}
        fn reframe(
            &mut self,
            generation: u64,
            target: u64,
            _: usize,
        ) -> Result<OwnedSnapshot, ReadError> {
            assert_eq!(target, 1);
            self.read(generation)
        }
        fn set_events(&mut self, events: Arc<EventSignal>) {
            self.events = Some(events);
        }
    }
    pub(super) fn receipt(at: Instant) -> InjectionReceipt {
        InjectionReceipt {
            session_id: uuid::Uuid::new_v4(),
            record_id: uuid::Uuid::new_v4(),
            injection_id: uuid::Uuid::new_v4(),
            injection_epoch: 1,
            outcome: DispatchOutcome::CommandsPosted,
            dispatch_started_at: Some(at),
            dispatch_finished_at: Some(at),
            resolved_app: Some(crate::injector::ResolvedApp {
                process_id: 1,
                remote_bridge: false,
                app_name: Some("Fixture".into()),
                target_app: None,
            }),
        }
    }
    #[test]
    fn opt_out_releases_the_worker_and_disabled_dispatch_does_not_restart_it() {
        let _guard = diagnostics::TEST_LOCK.lock().unwrap();
        diagnostics::set_enabled(true);
        let worker = Arc::downgrade(&coordinator().unwrap().worker);
        assert!(worker.upgrade().is_some());
        diagnostics::set_enabled(false);
        assert!(worker.upgrade().is_none());
        assert!(prepare(begin_attempt(), 1).is_none());
        assert!(COORDINATOR.lock().unwrap().is_none());
    }

    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "activates isolated Windows Forms editors"]
    fn windows_quick_edit() {
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        use std::{fs, thread};
        let _guard = diagnostics::TEST_LOCK.lock().unwrap();
        let _ = env_logger::try_init();
        for kind in ["edit", "rich"] {
            let dir = tempfile::tempdir().unwrap();
            let mut fixture = Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-STA",
                    "-Command",
                    include_str!("../../../../scripts/post-edit/windows-fixture.ps1"),
                ])
                .env("VOICEX_FIXTURE_KIND", kind)
                .current_dir(dir.path())
                .creation_flags(0x08000000)
                .spawn()
                .unwrap();
            let pid = fixture.id();
            let mut wait_for = |name: &str| {
                let started = Instant::now();
                while !dir.path().join(name).exists() {
                    assert!(
                        started.elapsed() < Duration::from_secs(8)
                            && fixture.try_wait().unwrap().is_none(),
                        "waiting for {name}"
                    );
                    thread::sleep(Duration::from_millis(20));
                }
            };
            wait_for("ready");
            diagnostics::set_enabled(true);
            let c = coordinator().unwrap();
            let worker = &c.worker;
            let start = Instant::now();
            let pre = worker.capture(0, pid, READ_TIMEOUT).unwrap();
            assert_eq!(pre.selection_utf16, Some(5..5));
            println!("{kind} cold={:?}", start.elapsed());
            let mut times = Vec::new();
            for _ in 0..20 {
                let start = Instant::now();
                worker.read(0, READ_TIMEOUT).unwrap();
                times.push(start.elapsed());
            }
            times.sort();
            println!("{kind} reuse median={:?} p95={:?}", times[10], times[18]);

            // No keystrokes or clipboard access. Only the fixture can insert
            // its synthetic text. Exercise the real asynchronous handoff.
            let attempt = begin_attempt();
            let pending = prepare(attempt, pid).unwrap();
            let mut receipt = receipt(Instant::now());
            receipt.resolved_app.as_mut().unwrap().process_id = pid;
            fs::write(dir.path().join("start"), "").unwrap();
            let record = pending
                .dispatched_with_schedule(
                    receipt,
                    "VoiceX A".into(),
                    [
                        Duration::from_secs(2),
                        Duration::from_secs(3),
                        Duration::from_secs(4),
                    ],
                )
                .unwrap()
                .join()
                .unwrap()
                .expect("missing stable correction before clear");
            println!(
                "{kind} evidence={} end={}",
                record.range_evidence, record.end_reason
            );
            assert_eq!(record.strategy, "event_with_polling");
            assert_eq!(record.original_text, "VoiceX A");
            assert_eq!(record.edited_text, "VoiceX B");
            assert_eq!(record.end_reason, "field_cleared");
            assert!(record.stable);

            let generation = worker.invalidate();
            worker.capture(generation, pid, READ_TIMEOUT).unwrap();
            fs::write(dir.path().join("switch"), "").unwrap();
            wait_for("switched");
            assert!(worker.read(generation, READ_TIMEOUT).is_err());
            assert!(matches!(
                worker.capture(generation, pid, READ_TIMEOUT),
                Err(ReadError::SecureInput)
            ));
            diagnostics::set_enabled(false);
            fs::write(dir.path().join("stop"), "").unwrap();
            assert!(fixture.wait().unwrap().success());
        }
    }

    fn scripted_run(steps: Vec<Step>) -> Option<super::super::records::Record> {
        scripted_run_for("支座返力", steps)
    }
    fn scripted_run_for(injected: &str, steps: Vec<Step>) -> Option<super::super::records::Record> {
        let clock = VirtualClock(Arc::new(Mutex::new(Instant::now())));
        let start = clock.now();
        let stop = Arc::new(Mutex::new(None));
        let reader = ScriptedReader {
            clock: clock.clone(),
            steps: steps.into(),
            stop: Arc::clone(&stop),
            events: None,
            last: None,
        };
        let worker = ObserverWorker::start_with(move || reader).unwrap();
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(snapshot("", start))).unwrap();
        let attempt = begin_attempt();
        run(
            &worker,
            0,
            attempt,
            rx,
            stop,
            receipt(start),
            injected.into(),
            [
                Duration::from_secs(1),
                Duration::from_secs(2),
                Duration::from_secs(4),
            ],
            &clock,
        )
    }

    #[test]
    fn only_active_composition_extends_the_same_controls_baseline() {
        let _guard = diagnostics::TEST_LOCK.lock().unwrap();
        diagnostics::set_enabled(true);
        use Step::*;
        for (steps, retained, elapsed, error) in [
            (
                vec![Composing, Composing, Composing, Text("反力")],
                true,
                1200,
                None,
            ),
            (
                vec![Composing, Composing, ComposingThenCommit, Text("反力")],
                true,
                700,
                None,
            ),
            (vec![Composing], true, 3000, Some(Reason::CompositionActive)),
            (vec![Composing], false, 700, Some(Reason::CompositionActive)),
            (vec![NoValue], true, 700, Some(Reason::NoValue)),
            (
                vec![Composing, Composing, Composing, Text("改写"), Text("反力")],
                true,
                1200,
                Some(Reason::BaselineTransformed),
            ),
        ] {
            let start = Instant::now();
            let clock = VirtualClock(Arc::new(Mutex::new(start)));
            let stop = Arc::new(Mutex::new(None));
            let reader = ScriptedReader {
                clock: clock.clone(),
                steps: steps.into(),
                stop: stop.clone(),
                events: None,
                last: None,
            };
            let worker = ObserverWorker::start_with(move || reader).unwrap();
            let (tx, rx) = mpsc::channel();
            tx.send(if retained {
                Ok(snapshot("", start))
            } else {
                Err(ReadError::CompositionActive)
            })
            .unwrap();
            let result = establish_baseline(
                &worker,
                0,
                begin_attempt(),
                rx,
                &stop,
                &receipt(start),
                "反力",
                &clock,
            );
            assert_eq!(result.err().map(|failure| failure.reason), error);
            assert_eq!(clock.now() - start, Duration::from_millis(elapsed));
        }
        diagnostics::set_enabled(false);
    }

    struct LatePreReader {
        clock: VirtualClock,
        injected: String,
        stored_target: u64,
        reframes: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl Reader for LatePreReader {
        fn capture(&mut self, _: u64, _: u32, _: usize) -> Result<OwnedSnapshot, ReadError> {
            panic!("a successful pre-read must retain its control identity")
        }
        fn read(&mut self, _: u64) -> Result<OwnedSnapshot, ReadError> {
            panic!("the late pre-read's narrow window must be replaced")
        }
        fn reframe(
            &mut self,
            _: u64,
            target: u64,
            lookbehind: usize,
        ) -> Result<OwnedSnapshot, ReadError> {
            assert_eq!(lookbehind, self.injected.encode_utf16().count() + 2048);
            self.reframes.fetch_add(1, Ordering::SeqCst);
            if target != self.stored_target {
                return Err(ReadError::TargetChanged);
            }
            let mut after = snapshot(&format!("前{}后", self.injected), self.clock.now());
            let caret = 1 + self.injected.encode_utf16().count();
            after.selection_utf16 = Some(caret..caret);
            Ok(after)
        }
        fn clear(&mut self) {}
    }

    #[test]
    fn a_successful_but_late_pre_read_expands_in_place_and_rejects_another_control() {
        let _guard = diagnostics::TEST_LOCK.lock().unwrap();
        diagnostics::set_enabled(true);
        for stored_target in [1, 2] {
            let start = Instant::now();
            let clock = VirtualClock(Arc::new(Mutex::new(start + Duration::from_millis(20))));
            let injected = "声".repeat(3000);
            let reframes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let reader = LatePreReader {
                clock: clock.clone(),
                injected: injected.clone(),
                stored_target,
                reframes: Arc::clone(&reframes),
            };
            let worker = ObserverWorker::start_with(move || reader).unwrap();
            let (tx, rx) = mpsc::channel();
            tx.send(Ok(snapshot(
                &"声".repeat(2048),
                start + Duration::from_millis(10),
            )))
            .unwrap();
            let mut receipt = receipt(start);
            receipt.dispatch_finished_at = Some(clock.now());
            let attempt = begin_attempt();
            let result = establish_baseline(
                &worker,
                0,
                attempt,
                rx,
                &Arc::new(Mutex::new(None)),
                &receipt,
                &injected,
                &clock,
            );
            if stored_target == 1 {
                let baseline = result.unwrap_or_else(|f| panic!("baseline failed: {:?}", f.reason));
                assert_eq!(baseline.observation.original_text(), injected);
                assert_eq!(baseline.evidence, "post_anchored");
            } else {
                assert!(matches!(
                    result,
                    Err(BaselineFailure {
                        reason: Reason::TargetChanged,
                        ..
                    })
                ));
            }
            assert_eq!(reframes.load(Ordering::SeqCst), 1);
        }
        diagnostics::set_enabled(false);
    }

    struct SilentReader {
        clock: VirtualClock,
        start: Instant,
        advertises_events: bool,
        clear_at: Option<Duration>,
        unresolved_until: Option<Duration>,
        reads: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl Reader for SilentReader {
        fn capture(&mut self, _: u64, _: u32, _: usize) -> Result<OwnedSnapshot, ReadError> {
            self.read(0)
        }
        fn read(&mut self, _: u64) -> Result<OwnedSnapshot, ReadError> {
            let index = self.reads.fetch_add(1, Ordering::SeqCst);
            let elapsed = self.clock.now().duration_since(self.start);
            let text = if self.clear_at.is_some_and(|at| elapsed >= at) {
                ""
            } else if elapsed >= Duration::from_secs(2)
                && self.unresolved_until.is_some_and(|at| elapsed < at)
            {
                return match index % 3 {
                    0 => Err(ReadError::NoValue),
                    1 => Err(ReadError::CompositionActive),
                    _ => Ok(snapshot("支座返力继续写", self.clock.now())),
                };
            } else if elapsed >= Duration::from_secs(2) {
                "支座反力"
            } else {
                "支座返力"
            };
            let mut sample = snapshot(text, self.clock.now());
            sample.event_driven = self.advertises_events;
            Ok(sample)
        }
        fn clear(&mut self) {}
        fn reframe(
            &mut self,
            generation: u64,
            target: u64,
            _: usize,
        ) -> Result<OwnedSnapshot, ReadError> {
            assert_eq!(target, 1);
            self.read(generation)
        }
    }
    #[test]
    fn independent_polling_catches_silent_edits_and_send_with_a_bounded_read_count() {
        let _guard = diagnostics::TEST_LOCK.lock().unwrap();
        diagnostics::set_enabled(true);
        // Some providers report the insertion, then silently miss edits.
        for (advertises_events, initial_notification) in
            [(false, false), (true, false), (true, true)]
        {
            for (clear_at, unresolved_until) in [
                (None, None),
                (Some(Duration::from_secs(5)), None),
                // A long unresolved interval must leave enough reads to catch a late correction.
                (None, Some(Duration::from_secs(50))),
            ] {
                let clock = VirtualClock(Arc::new(Mutex::new(Instant::now())));
                let start = clock.now();
                let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
                let reader = SilentReader {
                    clock: clock.clone(),
                    start,
                    advertises_events,
                    clear_at,
                    unresolved_until,
                    reads: Arc::clone(&reads),
                };
                let worker = ObserverWorker::start_with(move || reader).unwrap();
                if initial_notification {
                    worker.events.notify(0, TEXT_CHANGED);
                }
                let (tx, rx) = mpsc::channel();
                tx.send(Ok(snapshot("", start))).unwrap();
                let attempt = begin_attempt();
                let record = run(
                    &worker,
                    0,
                    attempt,
                    rx,
                    Arc::new(Mutex::new(None)),
                    receipt(start),
                    "支座返力".into(),
                    [
                        Duration::from_secs(10),
                        Duration::from_secs(30),
                        Duration::from_secs(60),
                    ],
                    &clock,
                )
                .unwrap();
                assert_eq!(record.edited_text, "支座反力");
                assert_eq!(record.complete, clear_at.is_none());
                assert_eq!(
                    record.end_reason,
                    if clear_at.is_some() {
                        "field_cleared"
                    } else {
                        "timeout"
                    }
                );
                assert!(record.stable);
                let limit = if cfg!(target_os = "windows") && initial_notification {
                    26
                } else {
                    45
                };
                assert!(reads.load(Ordering::SeqCst) <= limit);
                if clear_at.is_some() {
                    assert!(clock.now().duration_since(start) < Duration::from_secs(7));
                }
            }
        }
        diagnostics::set_enabled(false);
    }
    #[test]
    fn descendant_focus_changes_are_verified_instead_of_ending_the_same_editor() {
        let _guard = diagnostics::TEST_LOCK.lock().unwrap();
        diagnostics::set_enabled(true);
        for first in [Step::Text("支座返力"), Step::TextThenFocus("支座返力")] {
            let record = scripted_run(vec![
                first,
                Step::TextThenFocus("支座反力"),
                Step::Text("支座反力"),
                Step::Text("支座反力"),
            ])
            .unwrap();
            assert_eq!(record.edited_text, "支座反力");
            assert!(record.stable && record.complete);
        }
        diagnostics::set_enabled(false);
    }

    #[test]
    fn quick_send_after_an_undo_or_refill_does_not_save_the_superseded_version() {
        let _guard = diagnostics::TEST_LOCK.lock().unwrap();
        diagnostics::set_enabled(true);
        for (stable, newer) in [
            ("支座反力", "支座返力"),
            ("支座返", "支座反力"),
            ("支座返利", "支座反力"),
        ] {
            for clear in [Step::Reset, Step::Text("")] {
                assert!(
                    scripted_run(vec![
                        Step::Text("支座返力"),
                        Step::Text(stable),
                        Step::TextThenNotify(stable),
                        Step::TextThenNotify(newer),
                        clear,
                    ])
                    .is_none()
                );
            }
        }
        diagnostics::set_enabled(false);
    }
    #[test]
    fn stable_correction_survives_clear_with_or_without_a_text_change_notification() {
        let _guard = diagnostics::TEST_LOCK.lock().unwrap();
        diagnostics::set_enabled(true);
        for confirmation in [Step::Text("支座反力"), Step::TextThenNotify("支座反力")] {
            let record = scripted_run(vec![
                Step::Text("支座返力"),
                Step::Text("支座反力"),
                confirmation,
                Step::Text(""),
            ])
            .expect("sending must retain the previously confirmed correction");
            assert_eq!(record.original_text, "支座返力");
            assert_eq!(record.edited_text, "支座反力");
            assert_eq!(record.substitutions, Some(1));
            assert_eq!(record.end_reason, "field_cleared");
            assert!(record.stable && !record.complete);
        }
        diagnostics::set_enabled(false);
    }

    #[test]
    fn composer_hints_never_replace_the_dictation_or_its_confirmed_correction() {
        let _guard = diagnostics::TEST_LOCK.lock().unwrap();
        diagnostics::set_enabled(true);
        let original = "按照你的审核意见，我们又更新了一版补丁，你再来 review 一下。";
        let corrected = "根据你的审核意见，我们又更新了一版补丁，你再来 review 一下。";
        for changed in [false, true] {
            let text = if changed { corrected } else { original };
            let record = scripted_run_for(
                original,
                vec![
                    Step::Text(original),
                    Step::Text(text),
                    Step::TextThenNotify(text),
                    Step::Reset,
                    // The next draft must not be read by this observation.
                    Step::Text("和 Codex 一起工作\n"),
                ],
            );
            if changed {
                let record = record.expect("retain the correction made before sending");
                assert_eq!(record.edited_text, corrected);
                assert!(record.stable && !record.complete);
                assert_eq!(record.end_reason, "field_cleared");
            } else {
                assert!(record.is_none(), "hints must not create an edit record");
            }
            assert_eq!(diagnostics::snapshot().reason, Reason::FieldCleared);
        }
        diagnostics::set_enabled(false);
    }

    #[test]
    fn undetected_hints_make_the_earlier_correction_unsafe_to_save() {
        let _guard = diagnostics::TEST_LOCK.lock().unwrap();
        diagnostics::set_enabled(true);
        let original = "按照你的审核意见，我们又更新了一版补丁，你再来 review 一下。";
        let corrected = "根据你的审核意见，我们又更新了一版补丁，你再来 review 一下。";
        let record = scripted_run_for(
            original,
            vec![
                Step::Undetected(original),
                Step::Undetected(corrected),
                Step::Undetected(corrected),
                Step::Undetected("\n今天帮你做些什么？@ 添加上下文，/调用技能与指令"),
            ],
        );
        assert!(record.is_none());
        assert_eq!(diagnostics::snapshot().reason, Reason::RangeAmbiguous);
        diagnostics::set_enabled(false);
    }

    #[test]
    fn a_reset_capable_editor_can_confirm_a_newline_but_not_identify_a_whole_rewrite() {
        let _guard = diagnostics::TEST_LOCK.lock().unwrap();
        diagnostics::set_enabled(true);
        let original = "有些 release 版本和 Debug 版本，好像差异挺大的。";
        for (edited, keep) in [
            ("和 Codex 一起工作\n", false),
            ("有些 release 版本和 Debug 版本，\n好像差异挺大的。", true),
        ] {
            let record = scripted_run_for(
                original,
                vec![
                    Step::Text(original),
                    Step::Text(edited),
                    Step::TextThenNotify(edited),
                    Step::Reset,
                    Step::Text("下一条输入"),
                ],
            );
            if !keep {
                assert!(record.is_none());
                continue;
            }
            let record = record.unwrap();
            assert_eq!(record.edited_text, edited);
            assert_eq!(record.end_reason, "field_cleared");
            assert!(record.stable && !record.complete);
        }
        diagnostics::set_enabled(false);
    }
    #[test]
    fn newer_unconfirmed_input_before_clear_blocks_the_cached_correction() {
        let _guard = diagnostics::TEST_LOCK.lock().unwrap();
        diagnostics::set_enabled(true);
        for newer in [
            Step::Text("支座反"),
            Step::Text("支座返fan"),
            Step::NoValue,
            Step::Composing,
            Step::WindowChanged,
        ] {
            for cleared in [Step::Text(""), Step::Reset] {
                let record = scripted_run(vec![
                    Step::Text("支座返力"),
                    Step::Text("支座反力"),
                    Step::TextThenNotify("支座反力"),
                    newer,
                    cleared,
                ]);
                assert!(record.is_none());
                assert_eq!(diagnostics::snapshot().reason, Reason::FieldCleared);
            }
        }
        diagnostics::set_enabled(false);
    }
    #[test]
    fn persistent_ambiguity_is_reported_without_saving_a_stale_version() {
        let _guard = diagnostics::TEST_LOCK.lock().unwrap();
        diagnostics::set_enabled(true);
        for unresolved in [Step::Text("支座反力继续写"), Step::WindowChanged] {
            let mut steps = vec![
                Step::Text("支座返力"),
                Step::Text("支座反力"),
                Step::TextThenNotify("支座反力"),
            ];
            steps.extend((0..8).map(|_| unresolved));
            assert!(scripted_run(steps).is_none());
            let status = diagnostics::snapshot();
            assert_eq!(status.status, Status::Partial);
            assert_eq!(status.reason, Reason::RangeAmbiguous);
        }
        diagnostics::set_enabled(false);
    }
    #[test]
    fn full_session_recovers_after_backspace_ambiguity_and_composition() {
        let _guard = diagnostics::TEST_LOCK.lock().unwrap();
        diagnostics::set_enabled(true);
        for middle in [
            Step::Composing,
            Step::WindowChanged,
            Step::NoValue,
            Step::Text("支座返fan"),
        ] {
            let record = scripted_run(vec![
                Step::Text("支座返力"),
                Step::Text("支座返"),
                middle,
                Step::Text("支座反力"),
                Step::Text("支座反力"),
                Step::Text("支座反力"),
                Step::Text("支座反力"),
            ])
            .unwrap();
            assert_eq!(
                (record.original_text.as_str(), record.edited_text.as_str()),
                ("支座返力", "支座反力")
            );
            assert!(record.stable && record.complete);
            assert_eq!(record.end_reason, "timeout");
        }
        diagnostics::set_enabled(false);
    }
    #[test]
    fn neither_unconfirmed_backspace_nor_deletion_before_unresolved_ime_is_saved() {
        let _guard = diagnostics::TEST_LOCK.lock().unwrap();
        diagnostics::set_enabled(true);
        assert!(
            scripted_run(vec![
                Step::Text("支座返力"),
                Step::Text("支座返"),
                Step::Text("")
            ])
            .is_none()
        );
        let record = scripted_run(vec![
            Step::Text("支座返力"),
            Step::Text("支座返"),
            Step::Text("支座返"),
            Step::Composing,
            Step::Composing,
            Step::Composing,
            Step::Composing,
            Step::Composing,
            Step::Composing,
            Step::Composing,
            Step::Composing,
        ]);
        assert!(record.is_none());
        diagnostics::set_enabled(false);
    }
    #[test]
    fn full_session_recovers_even_if_the_deleted_state_was_previously_stable() {
        let _guard = diagnostics::TEST_LOCK.lock().unwrap();
        diagnostics::set_enabled(true);
        let record = scripted_run(vec![
            Step::Text("支座返力"),
            Step::Text("支座返"),
            Step::Text("支座返"),
            Step::Composing,
            Step::Text("支座反力"),
            Step::Text("支座反力"),
            Step::Text("支座反力"),
            Step::Text("支座反力"),
        ])
        .unwrap();
        assert_eq!(record.edited_text, "支座反力");
        assert!(record.stable && record.complete);
        diagnostics::set_enabled(false);
    }
    #[test]
    fn full_session_discards_cancelled_text_and_reinjection_cannot_enter_the_old_record() {
        let _guard = diagnostics::TEST_LOCK.lock().unwrap();
        diagnostics::set_enabled(true);
        assert!(
            scripted_run(vec![
                Step::Text("支座返力"),
                Step::Text("支座反力"),
                Step::Text("支座反力"),
                Step::Cancel
            ])
            .is_none()
        );
        assert_eq!(diagnostics::snapshot().reason, Reason::SessionCancelled);
        let record = scripted_run(vec![
            Step::Text("支座返力"),
            Step::Text("支座反力"),
            Step::Text("支座反力"),
            Step::Reinject,
        ])
        .unwrap();
        assert_eq!(record.edited_text, "支座反力");
        assert_eq!(record.end_reason, "next_injection");
        assert!(record.stable && !record.complete);
        diagnostics::set_enabled(false);
    }

    #[test]
    fn next_recording_settles_final_edit_instead_of_keeping_intermediate_edit() {
        let _guard = diagnostics::TEST_LOCK.lock().unwrap();
        diagnostics::set_enabled(true);
        for steps in [
            vec![
                Step::Text("支座返力"),
                Step::NextRecording("支座反力"),
                Step::Text("支座反力"),
            ],
            vec![
                Step::Text("支座返力"),
                Step::NextRecordingNoValue,
                Step::Text("支座反力"),
                Step::Text("支座反力"),
            ],
        ] {
            let record = scripted_run(steps)
                .expect("next_recording settle read should confirm the final edit");
            assert_eq!(record.edited_text, "支座反力");
            assert_eq!(record.end_reason, "next_recording");
            assert!(record.stable && record.complete);
            assert!(!record.has_newer_unconfirmed_input);
        }
        let c = coordinator().unwrap();
        let stop = Arc::new(Mutex::new(Some(EndReason::NextRecording)));
        *c.active.lock().unwrap() = Some((0, Arc::clone(&stop)));
        c.invalidate(EndReason::SessionCancelled);
        assert_eq!(*stop.lock().unwrap(), Some(EndReason::NextRecording));
        diagnostics::set_enabled(false);
    }

    #[test]
    fn failure_before_resolving_a_target_cannot_leave_the_status_verifying() {
        let _guard = diagnostics::TEST_LOCK.lock().unwrap();
        diagnostics::set_enabled(true);
        let attempt = begin_attempt();
        let mut failed = receipt(Instant::now());
        failed.outcome = DispatchOutcome::Failed {
            code: "modifiers_held",
        };
        failed.resolved_app = None;
        failed.dispatch_started_at = None;
        failed.dispatch_finished_at = None;
        finish_dispatch(attempt, failed, "未派发".into(), None);
        assert_eq!(
            (
                diagnostics::snapshot().status,
                diagnostics::snapshot().reason
            ),
            (Status::Skipped, Reason::DispatchFailed)
        );
        diagnostics::set_enabled(false);
    }
    #[test]
    fn short_whole_replacements_and_sentence_deletions_do_not_create_history_records() {
        let _guard = diagnostics::TEST_LOCK.lock().unwrap();
        diagnostics::set_enabled(true);
        for (original, next) in [
            ("返利", "反力"),
            ("要复核。请把报告发给我。", "请把报告发给我。"),
        ] {
            assert!(
                scripted_run_for(
                    original,
                    vec![
                        Step::Text(original),
                        Step::Text(next),
                        Step::Text(next),
                        Step::Reset,
                    ]
                )
                .is_none()
            );
        }
        diagnostics::set_enabled(false);
    }

    #[test]
    fn record_contains_only_latest_injected_slice_and_keeps_partial_evidence() {
        let at = Instant::now();
        let before = Snapshot {
            target: 1,
            text: "前后",
            selection_utf16: Some(1..1),
        };
        let after = Snapshot {
            target: 1,
            text: "前支座返力后",
            selection_utf16: Some(5..5),
        };
        let tracker = RangeTracker::from_before_after(&before, &after, "支座返力").unwrap();
        let mut observation = Observation::new(1, tracker, at);
        let edited = Snapshot {
            target: 1,
            text: "前支座反力后",
            selection_utf16: Some(5..5),
        };
        observation
            .sample(1, &edited, at + Duration::from_secs(1))
            .unwrap();
        observation
            .sample(1, &edited, at + Duration::from_secs(2))
            .unwrap();
        let app = crate::injector::ResolvedApp {
            process_id: 1,
            remote_bridge: false,
            app_name: Some("Fixture".into()),
            target_app: None,
        };
        let receipt = InjectionReceipt {
            session_id: uuid::Uuid::new_v4(),
            record_id: uuid::Uuid::new_v4(),
            injection_id: uuid::Uuid::new_v4(),
            injection_epoch: 1,
            outcome: DispatchOutcome::CommandsPosted,
            dispatch_started_at: Some(at),
            dispatch_finished_at: Some(at),
            resolved_app: Some(app.clone()),
        };
        let result = observation.progress(EndReason::NextInjection);
        let record = record_for(
            &receipt,
            &app,
            at,
            &observation,
            &result,
            Reason::NextInjection,
            "checkpoint_only",
            "before_after_verified",
        )
        .unwrap();
        assert_eq!(
            (record.original_text.as_str(), record.edited_text.as_str()),
            ("支座返力", "支座反力")
        );
        assert_eq!(record.record_id, receipt.record_id.to_string());
        assert_eq!(record.end_reason, "next_injection");
        assert!(!record.complete);
        assert!(record.last_observed_at > record.timestamp);
        // A confirmed undo replaces the earlier correction, leaving no net pair.
        observation
            .sample(1, &after, at + Duration::from_secs(3))
            .unwrap();
        observation
            .sample(1, &after, at + Duration::from_secs(4))
            .unwrap();
        let result = observation.progress(EndReason::Timeout);
        assert!(
            record_for(
                &receipt,
                &app,
                at,
                &observation,
                &result,
                Reason::Timeout,
                "checkpoint_only",
                "before_after_verified"
            )
            .is_none()
        );
    }
    #[test]
    fn pre_read_timeout_before_receipt_handoff_reports_failure_instead_of_staying_verifying() {
        let _guard = diagnostics::TEST_LOCK.lock().unwrap();
        diagnostics::set_enabled(true);
        let attempt = begin_attempt();
        let clock = VirtualClock(Arc::new(Mutex::new(Instant::now())));
        let stop = Arc::new(Mutex::new(None));
        let reader = ScriptedReader {
            clock: clock.clone(),
            steps: VecDeque::new(),
            stop: Arc::clone(&stop),
            events: None,
            last: None,
        };
        let worker = ObserverWorker::start_with(move || reader).unwrap();
        // A timeout invalidates the current generation before handing off its result.
        assert_eq!(worker.invalidate(), 1);
        let (tx, rx) = mpsc::channel();
        tx.send(Err(ReadError::TimedOut {
            invalidated_generation: 1,
        }))
        .unwrap();
        run(
            &worker,
            0,
            attempt,
            rx,
            stop,
            receipt(clock.now()),
            "synthetic".into(),
            [
                Duration::from_secs(10),
                Duration::from_secs(30),
                Duration::from_secs(60),
            ],
            &clock,
        );
        let status = diagnostics::snapshot();
        assert_eq!(
            error_generation(
                &worker,
                0,
                ReadError::TimedOut {
                    invalidated_generation: 1
                }
            ),
            Some(1)
        );
        worker.invalidate();
        assert_eq!(
            error_generation(
                &worker,
                0,
                ReadError::TimedOut {
                    invalidated_generation: 1
                }
            ),
            None
        );
        diagnostics::set_enabled(false);
        assert_eq!(
            (status.status, status.reason),
            (Status::ReadFailed, Reason::ReadTimeout)
        );
    }
}
