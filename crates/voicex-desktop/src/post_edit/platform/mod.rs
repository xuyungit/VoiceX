//! Dedicated native observation worker. The worker owns every native handle;
//! callers receive only bounded text snapshots and opaque generation tokens.

use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

static NEXT_TARGET: AtomicU64 = AtomicU64::new(1);

fn target_token() -> u64 {
    NEXT_TARGET.fetch_add(1, Ordering::Relaxed)
}

#[cfg(target_os = "macos")]
mod macos;
#[cfg(all(test, target_os = "macos"))]
mod macos_tests;
mod window;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "macos")]
use macos::NativeReader;
#[cfg(target_os = "windows")]
use windows::NativeReader;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    Unsupported,
    PermissionDenied,
    SecureInput,
    SecurityUnknown,
    TargetChanged,
    NoValue,
    /// The retained editor now contains only non-editable display text.
    /// This is an observation boundary, not evidence of a particular send key.
    FieldCleared,
    TooLarge,
    WindowChanged,
    Native(i32),
    WorkerBusy,
    TimedOut {
        invalidated_generation: u64,
    },
    CompositionActive,
    StaleGeneration,
}

pub use voicex_core::post_edit::{CompositionState, OwnedSnapshot};

/// A value-only control can imply a caret position only when it is empty.
fn selection_for_value_only(is_empty: bool) -> Option<Range<usize>> {
    is_empty.then_some(0..0)
}

/// Empty composers leave the caret before their non-editable hints, possibly
/// after a zero-width anchor. A caret after an atomic mention, or a text
/// selection, is not a reset signal.
pub(super) fn empty_caret_prefix(text: &str, selection: &Range<usize>) -> bool {
    selection.start == selection.end
        && selection.start
            <= text
                .chars()
                .take_while(|&c| super::range::is_blank(c))
                .map(char::len_utf16)
                .sum::<usize>()
}

pub const TEXT_CHANGED: u8 = 1;
pub const FOCUS_CHANGED: u8 = 2;
pub const DESTROYED: u8 = 4;
pub const CONTROL: u8 = 8;
pub const COMPOSITION_FINALIZED: u8 = 16;

/// Native callbacks only coalesce flags. No text or native handles cross here.
#[derive(Default)]
pub struct EventSignal {
    state: Mutex<(u64, u8)>,
    wake: Condvar,
}
impl EventSignal {
    fn reset(&self, generation: u64) {
        *self.state.lock().unwrap() = (generation, 0);
        self.wake.notify_all();
    }
    pub fn notify(&self, generation: u64, flags: u8) {
        // No unwinding into a native callback, even if a waiter panicked.
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.0 == generation && state.1 & flags != flags {
            state.1 |= flags;
            self.wake.notify_all();
        }
    }
    pub fn wait(&self, generation: u64, timeout: Duration) -> u8 {
        let state = self.state.lock().unwrap();
        let (mut state, _) = self
            .wake
            .wait_timeout_while(state, timeout, |state| {
                state.0 == generation && state.1 == 0
            })
            .unwrap();
        if state.0 != generation {
            return 0;
        }
        std::mem::take(&mut state.1)
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
enum ReadTarget {
    Capture(u32, usize),
    Retained,
    Reframe(u64, usize),
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
enum Request {
    Read(
        u64,
        ReadTarget,
        mpsc::SyncSender<Result<OwnedSnapshot, ReadError>>,
    ),
    Reset(u64),
}

/// A single long-lived worker, with a one-entry queue and no replacement
/// threads when native calls time out. Drop closes its channel when idle.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub struct ObserverWorker {
    generation: Arc<AtomicU64>,
    busy: Arc<AtomicBool>,
    sender: mpsc::SyncSender<Request>,
    // Drop after the sender so the awakened worker sees Disconnected.
    #[cfg(target_os = "macos")]
    wake: macos::WakeOnDisconnect,
    pub events: Arc<EventSignal>,
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) trait Reader {
    fn capture(
        &mut self,
        generation: u64,
        expected_pid: u32,
        lookbehind: usize,
    ) -> Result<OwnedSnapshot, ReadError>;
    fn read(&mut self, generation: u64) -> Result<OwnedSnapshot, ReadError>;
    fn reframe(
        &mut self,
        generation: u64,
        target: u64,
        lookbehind: usize,
    ) -> Result<OwnedSnapshot, ReadError>;
    fn clear(&mut self);
    fn set_events(&mut self, _events: Arc<EventSignal>) {}
    #[cfg(target_os = "macos")]
    fn watching(&self) -> bool {
        false
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl Reader for NativeReader {
    fn capture(
        &mut self,
        generation: u64,
        expected_pid: u32,
        lookbehind: usize,
    ) -> Result<OwnedSnapshot, ReadError> {
        NativeReader::capture(self, generation, expected_pid, lookbehind)
    }
    fn read(&mut self, generation: u64) -> Result<OwnedSnapshot, ReadError> {
        NativeReader::read(self, generation)
    }
    fn reframe(
        &mut self,
        generation: u64,
        target: u64,
        lookbehind: usize,
    ) -> Result<OwnedSnapshot, ReadError> {
        NativeReader::reframe(self, generation, target, lookbehind)
    }
    fn clear(&mut self) {
        NativeReader::clear(self);
    }
    fn set_events(&mut self, events: Arc<EventSignal>) {
        NativeReader::set_events(self, events);
    }
    #[cfg(target_os = "macos")]
    fn watching(&self) -> bool {
        self.watching()
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl ObserverWorker {
    pub fn start() -> std::io::Result<Self> {
        Self::start_with(NativeReader::new)
    }

    pub(super) fn start_with<R: Reader + 'static>(
        create: impl FnOnce() -> R + Send + 'static,
    ) -> std::io::Result<Self> {
        let (sender, receiver) = mpsc::sync_channel(1);
        #[cfg(target_os = "macos")]
        let wake = macos::WakeOnDisconnect::default();
        #[cfg(target_os = "macos")]
        let worker_wake = Arc::clone(&wake.0);
        let generation = Arc::new(AtomicU64::new(0));
        let current = Arc::clone(&generation);
        let busy = Arc::new(AtomicBool::new(false));
        let worker_busy = Arc::clone(&busy);
        let events = Arc::new(EventSignal::default());
        let worker_events = Arc::clone(&events);
        std::thread::Builder::new()
            .name("post-edit-observer".into())
            .spawn(move || {
                let mut reader = create();
                reader.set_events(worker_events);
                let mut owned_generation = current.load(Ordering::SeqCst);
                loop {
                    let generation = current.load(Ordering::SeqCst);
                    if generation != owned_generation {
                        reader.clear();
                        owned_generation = generation;
                    }
                    #[cfg(target_os = "macos")]
                    let request = if reader.watching() {
                        // Register before checking the queue. A signal sent between
                        // try_recv and wait stays pending on the run loop source.
                        let wake = worker_wake.get_or_init(macos::RequestWake::install);
                        match receiver.try_recv() {
                            Ok(request) => request,
                            Err(mpsc::TryRecvError::Empty) => {
                                wake.wait();
                                continue;
                            }
                            Err(mpsc::TryRecvError::Disconnected) => break,
                        }
                    } else {
                        match receiver.recv() {
                            Ok(request) => request,
                            Err(_) => break,
                        }
                    };
                    #[cfg(target_os = "windows")]
                    let Ok(request) = receiver.recv() else { break };
                    let (id, target, reply) = match request {
                        Request::Read(id, target, reply) => (id, target, reply),
                        Request::Reset(generation) => {
                            if current.load(Ordering::SeqCst) == generation {
                                reader.clear();
                            }
                            continue;
                        }
                    };
                    if current.load(Ordering::SeqCst) == id {
                        let started = Instant::now();
                        let operation = match target {
                            ReadTarget::Capture(..) => "capture",
                            ReadTarget::Retained => "read",
                            ReadTarget::Reframe(..) => "reframe",
                        };
                        let result = match target {
                            ReadTarget::Capture(pid, context) => reader.capture(id, pid, context),
                            ReadTarget::Retained => reader.read(id),
                            ReadTarget::Reframe(token, context) => {
                                reader.reframe(id, token, context)
                            }
                        };
                        log::debug!("Post-edit native operation: generation={}, operation={}, elapsed_us={}, outcome={:?}", id, operation, started.elapsed().as_micros(), result.as_ref().map(|_| ()).map_err(|e| *e));
                        if current.load(Ordering::SeqCst) == id {
                            // Receiving the reply lets the caller immediately
                            // request another read. Publish availability first;
                            // otherwise that read can spuriously see WorkerBusy.
                            worker_busy.store(false, Ordering::SeqCst);
                            let _ = reply.try_send(result);
                            continue;
                        } else {
                            reader.clear();
                        }
                    } else {
                        reader.clear();
                    }
                    worker_busy.store(false, Ordering::SeqCst);
                }
            })?;
        Ok(Self {
            generation,
            busy,
            sender,
            #[cfg(target_os = "macos")]
            wake,
            events,
        })
    }

    fn try_send(&self, request: Request) -> Result<(), mpsc::TrySendError<Request>> {
        self.sender.try_send(request)?;
        #[cfg(target_os = "macos")]
        self.wake.signal();
        Ok(())
    }

    /// Invalidates queued requests and in-flight responses without waiting for
    /// an OS call that cannot be cancelled.
    pub fn invalidate(&self) -> u64 {
        let generation = self
            .generation
            .fetch_add(1, Ordering::SeqCst)
            .wrapping_add(1);
        let _ = self.try_send(Request::Reset(generation));
        self.events.reset(generation);
        generation
    }

    pub fn is_current(&self, generation: u64) -> bool {
        self.generation.load(Ordering::SeqCst) == generation
    }

    pub fn invalidate_if_current(&self, generation: u64) {
        if self
            .generation
            .compare_exchange(
                generation,
                generation.wrapping_add(1),
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_ok()
        {
            self.events.reset(generation.wrapping_add(1));
            let _ = self.try_send(Request::Reset(generation.wrapping_add(1)));
        }
    }

    pub fn capture(
        &self,
        generation: u64,
        expected_pid: u32,
        timeout: Duration,
    ) -> Result<OwnedSnapshot, ReadError> {
        self.request(
            generation,
            timeout,
            ReadTarget::Capture(expected_pid, window::CONTEXT_UNITS),
        )
    }

    /// A post-only baseline must include the entire expected insertion before
    /// the caret, even when the document is much larger than the read budget.
    pub fn capture_for_insertion(
        &self,
        generation: u64,
        pid: u32,
        units: usize,
        timeout: Duration,
    ) -> Result<OwnedSnapshot, ReadError> {
        self.request(
            generation,
            timeout,
            ReadTarget::Capture(pid, units.saturating_add(window::CONTEXT_UNITS)),
        )
    }

    /// Expand a late pre-read's window without rebinding to another control.
    pub fn reframe_for_insertion(
        &self,
        generation: u64,
        target: u64,
        units: usize,
        timeout: Duration,
    ) -> Result<OwnedSnapshot, ReadError> {
        self.request(
            generation,
            timeout,
            ReadTarget::Reframe(target, units.saturating_add(window::CONTEXT_UNITS)),
        )
    }

    pub fn read(&self, generation: u64, timeout: Duration) -> Result<OwnedSnapshot, ReadError> {
        self.request(generation, timeout, ReadTarget::Retained)
    }

    fn request(
        &self,
        generation: u64,
        timeout: Duration,
        target: ReadTarget,
    ) -> Result<OwnedSnapshot, ReadError> {
        if self.generation.load(Ordering::SeqCst) != generation {
            return Err(ReadError::StaleGeneration);
        }
        if self
            .busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(ReadError::WorkerBusy);
        }
        let (reply, receiver) = mpsc::sync_channel(1);
        let request = Request::Read(generation, target, reply);
        let deadline = Instant::now() + timeout;
        let mut request = request;
        loop {
            match self.try_send(request) {
                Ok(()) => break,
                Err(mpsc::TrySendError::Full(returned))
                    if Instant::now() < deadline && self.is_current(generation) =>
                {
                    request = returned;
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(_) => {
                    self.busy.store(false, Ordering::SeqCst);
                    return Err(ReadError::WorkerBusy);
                }
            }
        }
        let result = match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            Ok(result) => result,
            Err(_) => {
                let invalidated = self.generation.compare_exchange(
                    generation,
                    generation.wrapping_add(1),
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                );
                if invalidated.is_ok() {
                    self.events.reset(generation.wrapping_add(1));
                    let _ = self.try_send(Request::Reset(generation.wrapping_add(1)));
                } else {
                    return Err(ReadError::StaleGeneration);
                }
                return Err(ReadError::TimedOut {
                    invalidated_generation: generation.wrapping_add(1),
                });
            }
        };
        if self.generation.load(Ordering::SeqCst) != generation {
            return Err(ReadError::StaleGeneration);
        }
        result
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "windows")))]
mod tests {
    use super::*;
    #[test]
    fn only_an_empty_value_implies_a_caret() {
        assert_eq!(selection_for_value_only(true), Some(0..0));
        assert_eq!(selection_for_value_only(false), None);
    }

    #[test]
    fn reset_caret_must_precede_the_display_text() {
        assert!(empty_caret_prefix("和 Codex 一起工作", &(0..0)));
        assert!(empty_caret_prefix(" \n提示", &(2..2)));
        assert!(!empty_caret_prefix("提示", &(0..2)));
        assert!(!empty_caret_prefix("提示", &(2..2)));
        assert!(!empty_caret_prefix(" \n提示", &(3..3)));
        // Slate keeps U+FEFF before the hint and places the caret after it.
        assert!(empty_caret_prefix("\u{FEFF}\n今天帮你做些什么？", &(1..1)));
        assert!(!empty_caret_prefix("\u{FEFF}\n今天帮你做些什么？", &(3..3)));
    }

    #[cfg(feature = "integration-tests")]
    struct BlockingReader {
        started: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
        cleared: mpsc::Sender<()>,
    }
    #[cfg(feature = "integration-tests")]
    impl Reader for BlockingReader {
        // Exercise the subscribed worker's actual run loop without requesting AX access.
        #[cfg(target_os = "macos")]
        fn watching(&self) -> bool {
            true
        }
        fn capture(
            &mut self,
            generation: u64,
            _: u32,
            _: usize,
        ) -> Result<OwnedSnapshot, ReadError> {
            self.started.send(()).unwrap();
            self.release.recv().unwrap();
            Ok(OwnedSnapshot {
                target: generation,
                process_id: 1,
                text: "synthetic".into(),
                selection_utf16: Some(0..0),
                read_at: Instant::now(),
                event_driven: false,
                composition: CompositionState::Unknown,
                reset_detection: false,
            })
        }
        fn read(&mut self, _: u64) -> Result<OwnedSnapshot, ReadError> {
            Err(ReadError::NoValue)
        }
        fn reframe(&mut self, _: u64, _: u64, _: usize) -> Result<OwnedSnapshot, ReadError> {
            Err(ReadError::Unsupported)
        }
        fn clear(&mut self) {
            let _ = self.cleared.send(());
        }
    }

    #[cfg(feature = "integration-tests")]
    #[test]
    fn completed_reads_release_the_worker_before_replying() {
        let (started, _started_rx) = mpsc::channel();
        let (release, release_rx) = mpsc::channel();
        let (cleared, cleared_rx) = mpsc::channel();
        let worker = ObserverWorker::start_with(move || BlockingReader {
            started,
            release: release_rx,
            cleared,
        })
        .unwrap();
        for _ in 0..1_000 {
            release.send(()).unwrap();
            worker.capture(0, 1, Duration::from_secs(1)).unwrap();
            assert!(
                !worker.busy.load(Ordering::SeqCst),
                "reply published before worker became available"
            );
        }
        worker.invalidate();
        cleared_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        drop(worker);
        // A generation change can issue more than one clear. The worker's
        // sender must disconnect even if there are no more AX events.
        while cleared_rx.recv_timeout(Duration::from_secs(1)).is_ok() {}
        assert_eq!(cleared_rx.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    }

    #[cfg(feature = "integration-tests")]
    #[test]
    fn timed_out_native_call_blocks_replacement_and_discards_its_late_result() {
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (cleared_tx, cleared_rx) = mpsc::channel();
        let worker = Arc::new(
            ObserverWorker::start_with(move || BlockingReader {
                started: started_tx,
                release: release_rx,
                cleared: cleared_tx,
            })
            .unwrap(),
        );
        let other = Arc::clone(&worker);
        let call = std::thread::spawn(move || other.capture(0, 1, Duration::from_millis(50)));
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(matches!(
            call.join().unwrap(),
            Err(ReadError::TimedOut { .. })
        ));
        assert!(matches!(
            worker.capture(1, 1, Duration::from_millis(20)),
            Err(ReadError::WorkerBusy)
        ));
        release_tx.send(()).unwrap();
        cleared_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(!worker.is_current(0));
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "read-only focused-control metadata; does not read text or change focus"]
    fn focused_control_metadata() {
        let pid = std::env::var("VOICEX_POST_EDIT_METADATA_PID")
            .expect("target PID")
            .parse::<u32>()
            .unwrap();
        let before = super::macos::BODY_READS.load(Ordering::SeqCst);
        println!("metadata probe: {:?}", super::macos::metadata_probe(pid));
        assert_eq!(super::macos::BODY_READS.load(Ordering::SeqCst), before);
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "reads only the focused synthetic browser fixture"]
    fn live_browser_fixture() {
        let pid = std::env::var("VOICEX_POST_EDIT_FIXTURE_PID")
            .expect("fixture PID")
            .parse::<u32>()
            .unwrap();
        let kind = std::env::var("VOICEX_POST_EDIT_FIXTURE_KIND").expect("fixture kind");
        println!(
            "focused role: {:?}, subrole attribute: {:?}",
            super::macos::fixture_role_diagnostic(pid),
            super::macos::fixture_subrole_diagnostic(pid)
        );
        println!(
            "synthetic focus attribute names: {:?}",
            super::macos::fixture_capabilities(pid)
        );
        let worker = ObserverWorker::start().unwrap();
        let before_reads = super::macos::BODY_READS.load(Ordering::SeqCst);
        let result = worker.capture(0, pid, Duration::from_millis(800));
        println!(
            "{kind}: {}",
            match &result {
                Ok(_) => "readable".to_owned(),
                Err(error) => format!("{error:?}"),
            }
        );
        if kind == "password" {
            assert!(result.is_err(), "password fixture must not expose text");
            assert_eq!(
                super::macos::BODY_READS.load(Ordering::SeqCst),
                before_reads,
                "password text must never be requested, including an incomplete tree"
            );
        } else if let Ok(snapshot) = result {
            assert_eq!(snapshot.text, "左返利右");
        } else if std::env::var("VOICEX_POST_EDIT_EXPECT_READABLE").as_deref() == Ok("1") {
            panic!("complete synthetic Chrome tree must be readable");
        }
        if std::env::var("VOICEX_POST_EDIT_BROWSER_SESSION").as_deref() == Ok("session") {
            use crate::post_edit::{
                coordinator,
                diagnostics::{self, Status},
            };
            diagnostics::set_enabled(true);
            let attempt = coordinator::begin_attempt();
            let (tx, rx) = mpsc::sync_channel(1);
            let receipt = crate::injector::inject_serialized_with_receipt(
                "反力",
                crate::injector::InjectionGuard::default(),
                crate::injector::AttemptIdentity {
                    session_id: uuid::Uuid::new_v4(),
                    record_id: uuid::Uuid::new_v4(),
                    injection_epoch: 1,
                },
                || {
                    tx.send(coordinator::prepare(attempt, pid).unwrap())
                        .unwrap();
                    (
                        crate::injector::TextInjector::with_mode(
                            crate::injector::TextInjectionMode::Typing,
                            false,
                        ),
                        Some(crate::injector::ResolvedApp {
                            process_id: pid,
                            remote_bridge: false,
                            app_name: Some("Fixture".into()),
                            target_app: None,
                        }),
                    )
                },
            );
            rx.recv().unwrap().dispatched(receipt, "反力".into());
            let deadline = Instant::now() + Duration::from_secs(4);
            let status = loop {
                let status = diagnostics::snapshot();
                if status.substitutions == Some(1) {
                    break status;
                }
                assert!(
                    Instant::now() < deadline,
                    "Chrome synthetic session failed: {status:?}"
                );
                std::thread::sleep(Duration::from_millis(20));
            };
            assert_eq!(status.status, Status::Observing);
            assert_eq!(status.strategy, Some("event_with_polling"));
            diagnostics::set_enabled(false);
            println!("Chrome actual injection, baseline and edit notification: passed");
        }
    }

    #[test]
    fn event_storms_coalesce_without_losing_control_or_accepting_stale_callbacks() {
        let events = EventSignal::default();
        events.reset(3);
        for _ in 0..1000 {
            events.notify(3, TEXT_CHANGED);
        }
        events.notify(3, CONTROL | FOCUS_CHANGED);
        assert_eq!(
            events.wait(3, Duration::ZERO),
            TEXT_CHANGED | CONTROL | FOCUS_CHANGED
        );
        events.reset(4);
        events.notify(3, TEXT_CHANGED | DESTROYED);
        assert_eq!(events.wait(4, Duration::ZERO), 0);
        events.notify(4, CONTROL);
        assert_eq!(events.wait(4, Duration::ZERO), CONTROL);
    }
}
