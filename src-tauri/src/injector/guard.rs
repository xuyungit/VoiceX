//! Preconditions for sending input, without reading the destination's text.

use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
use core_graphics::event::{CGEventFlags, CGKeyCode, KeyCode};
#[cfg(target_os = "macos")]
use core_graphics::event_source::CGEventSourceStateID;

use super::InjectorError;

const POLL_INTERVAL: Duration = Duration::from_millis(10);
#[cfg(target_os = "macos")]
const MODIFIER_RELEASE_TIMEOUT: Duration = Duration::from_secs(3);

// Caps Lock is a toggle. Fn is checked by keycode below.
#[cfg(target_os = "macos")]
const SHORTCUT_FLAGS: CGEventFlags = CGEventFlags::CGEventFlagCommand
    .union(CGEventFlags::CGEventFlagControl)
    .union(CGEventFlags::CGEventFlagAlternate)
    .union(CGEventFlags::CGEventFlagShift);

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventSourceFlagsState(state_id: u32) -> u64;
    fn CGEventSourceKeyState(state_id: CGEventSourceStateID, key: CGKeyCode) -> bool;
}

/// A cancellation predicate belongs to one attempt. Session callers include
/// their generation in it, so resetting a shared cancel flag cannot revive an
/// older attempt that was waiting for the injection lock.
#[derive(Clone)]
pub struct InjectionGuard {
    cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    #[cfg(target_os = "windows")]
    pub(super) paste_target: Option<super::windows_paste::Target>,
}

impl Default for InjectionGuard {
    fn default() -> Self {
        Self::new(|| false)
    }
}

impl InjectionGuard {
    pub fn new(cancelled: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        Self {
            cancelled: Arc::new(cancelled),
            #[cfg(target_os = "windows")]
            paste_target: None,
        }
    }

    pub(super) fn check_cancelled(&self) -> Result<(), InjectorError> {
        if (self.cancelled)() {
            return Err(InjectorError::Cancelled);
        }
        Ok(())
    }

    /// Check again at the actual event boundary; clearing an event's flags
    /// does not mean the user has released their physical shortcut chord.
    #[cfg(target_os = "macos")]
    pub(super) fn check_before_event(&self) -> Result<(), InjectorError> {
        self.check_cancelled()?;
        // The user chooses the destination by placing focus. A focus change
        // must not cancel input or bind it back to the recording's original app.
        if !ModifierSample::read(CGEventSourceStateID::HIDSystemState)
            .held()
            .is_empty()
        {
            return Err(InjectorError::ModifiersHeld);
        }
        Ok(())
    }

    /// Bind the destination after queueing, just before resolving per-app
    /// settings. Focus during recording does not constrain the destination.
    pub(super) fn for_dispatch(&self) -> Result<Self, InjectorError> {
        self.wait_until_ready()?;
        Ok(Self {
            cancelled: self.cancelled.clone(),
            #[cfg(target_os = "windows")]
            paste_target: super::windows_paste::Target::current(),
        })
    }

    pub(super) fn wait_until_ready(&self) -> Result<(), InjectorError> {
        self.check_cancelled()?;
        #[cfg(target_os = "macos")]
        {
            let mut hid = ModifierSample::default();
            let result = self.wait_for_release(MODIFIER_RELEASE_TIMEOUT, || {
                hid = ModifierSample::read(CGEventSourceStateID::HIDSystemState);
                !hid.held().is_empty()
            });
            if matches!(result, Err(InjectorError::ModifiersHeld)) {
                log_modifier_timeout(hid);
            }
            result?;
        }
        Ok(())
    }

    #[cfg(any(target_os = "macos", test))]
    fn wait_for_release(
        &self,
        timeout: Duration,
        mut held: impl FnMut() -> bool,
    ) -> Result<(), InjectorError> {
        let deadline = Instant::now() + timeout;
        loop {
            self.check_cancelled()?;
            let is_held = held();
            self.check_cancelled()?;
            if !is_held {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(InjectorError::ModifiersHeld);
            }
            self.sleep(POLL_INTERVAL)?;
        }
    }

    /// Keep waits cancellable, including while a clipboard bridge cycles focus.
    pub(super) fn sleep(&self, duration: Duration) -> Result<(), InjectorError> {
        let deadline = Instant::now() + duration;
        loop {
            self.check_cancelled()?;
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(());
            }
            std::thread::sleep(remaining.min(POLL_INTERVAL));
        }
    }
}

#[cfg(target_os = "macos")]
#[derive(Default)]
struct ModifierSample {
    flags: CGEventFlags,
    fn_down: bool,
}

#[cfg(target_os = "macos")]
impl ModifierSample {
    fn read(state_id: CGEventSourceStateID) -> Self {
        Self {
            flags: CGEventFlags::from_bits_retain(unsafe {
                CGEventSourceFlagsState(state_id as u32)
            }),
            fn_down: unsafe { CGEventSourceKeyState(state_id, KeyCode::FUNCTION) },
        }
    }

    fn held(&self) -> CGEventFlags {
        // Navigation and function-key events can carry SecondaryFn with Fn up.
        let mut held = self.flags & SHORTCUT_FLAGS;
        held.set(CGEventFlags::CGEventFlagSecondaryFn, self.fn_down);
        held
    }
}

#[cfg(target_os = "macos")]
fn log_modifier_timeout(hid: ModifierSample) {
    use CGEventSourceStateID::{CombinedSessionState, HIDSystemState};

    // Use the HID sample that triggered the timeout. The other reads are taken
    // immediately afterwards and may already reflect a change in key state.
    let session = ModifierSample::read(CombinedSessionState);
    let shift_keys = |state_id| unsafe {
        (
            CGEventSourceKeyState(state_id, KeyCode::SHIFT),
            CGEventSourceKeyState(state_id, KeyCode::RIGHT_SHIFT),
        )
    };
    let (hid_left_shift, hid_right_shift) = shift_keys(HIDSystemState);
    let (session_left_shift, session_right_shift) = shift_keys(CombinedSessionState);
    log::warn!(
        "Injection modifier wait timed out: hid_flags={:#010x} hid_modifiers={:?} hid_fn_down={} \
         hid_left_shift={hid_left_shift} hid_right_shift={hid_right_shift} \
         session_flags={:#010x} session_modifiers={:?} session_fn_down={} \
         session_left_shift={session_left_shift} session_right_shift={session_right_shift}",
        hid.flags.bits(),
        hid.held(),
        hid.fn_down,
        session.flags.bits(),
        session.held(),
        session.fn_down,
    );
}

/// Bound the lifetime of queued main-thread work. A rendezvous cannot leave
/// a successful activation buffered after its receiver has timed out; an
/// undeliverable result is undone on the same thread that performed the work.
#[cfg(any(target_os = "macos", test))]
pub(super) fn dispatch_and_wait<T: Send + 'static>(
    dispatch: impl FnOnce(Box<dyn FnOnce() + Send>) -> Result<(), ()>,
    work: impl FnOnce() -> T + Send + 'static,
    abandoned: impl FnOnce(T) + Send + 'static,
    timeout: Duration,
) -> Option<T> {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (tx, rx) = std::sync::mpsc::sync_channel(0);
    let queued = Arc::new(AtomicBool::new(true));
    let callback_queued = queued.clone();
    dispatch(Box::new(move || {
        if callback_queued.swap(false, Ordering::SeqCst) {
            if let Err(std::sync::mpsc::SendError(result)) = tx.send(work()) {
                abandoned(result);
            }
        }
    }))
    .ok()?;
    let result = rx.recv_timeout(timeout).ok();
    queued.store(false, Ordering::SeqCst);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    #[test]
    fn resetting_the_shared_cancel_flag_does_not_revive_an_old_attempt() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let generation = Arc::new(AtomicU64::new(7));
        let guard = {
            let cancelled = cancelled.clone();
            let generation = generation.clone();
            InjectionGuard::new(move || {
                cancelled.load(Ordering::SeqCst) || generation.load(Ordering::SeqCst) != 7
            })
        };
        assert!(guard.check_cancelled().is_ok());
        cancelled.store(true, Ordering::SeqCst);
        generation.store(8, Ordering::SeqCst);
        cancelled.store(false, Ordering::SeqCst);
        assert!(matches!(
            guard.check_cancelled(),
            Err(InjectorError::Cancelled)
        ));
    }

    #[test]
    fn held_modifiers_timeout_without_sending_input() {
        let guard = InjectionGuard::default();
        assert!(matches!(
            guard.wait_for_release(Duration::ZERO, || true),
            Err(InjectorError::ModifiersHeld)
        ));
        guard.wait_for_release(Duration::ZERO, || false).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn fn_blocking_follows_the_key_state_even_when_the_aggregate_flag_disagrees() {
        let reported_flags = CGEventFlags::from_bits_retain(0x00a00100);
        for flags in [reported_flags, CGEventFlags::empty()] {
            assert!(ModifierSample {
                flags,
                fn_down: false
            }
            .held()
            .is_empty());
            assert_eq!(
                ModifierSample {
                    flags,
                    fn_down: true
                }
                .held(),
                CGEventFlags::CGEventFlagSecondaryFn
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn ignoring_an_incidental_fn_flag_preserves_other_held_modifiers() {
        for modifier in [
            CGEventFlags::CGEventFlagCommand,
            CGEventFlags::CGEventFlagControl,
            CGEventFlags::CGEventFlagAlternate,
            CGEventFlags::CGEventFlagShift,
        ] {
            let sample = ModifierSample {
                flags: modifier
                    | CGEventFlags::CGEventFlagSecondaryFn
                    | CGEventFlags::CGEventFlagAlphaShift,
                fn_down: false,
            };
            assert_eq!(sample.held(), modifier);
        }
    }

    #[test]
    fn cancellation_wins_even_when_modifiers_have_just_been_released() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        let guard = InjectionGuard::new(move || flag.load(Ordering::SeqCst));
        assert!(matches!(
            guard.wait_for_release(Duration::ZERO, || {
                cancelled.store(true, Ordering::SeqCst);
                false
            }),
            Err(InjectorError::Cancelled)
        ));
    }

    #[test]
    fn cancellation_interrupts_a_pre_paste_wait() {
        let guard = InjectionGuard::new(|| true);
        let started = Instant::now();
        assert!(matches!(
            guard.sleep(Duration::from_secs(10)),
            Err(InjectorError::Cancelled)
        ));
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn expired_queued_focus_work_never_runs() {
        let ran = Arc::new(AtomicBool::new(false));
        let work_ran = ran.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        assert_eq!(
            dispatch_and_wait(
                |task| {
                    tx.send(task).unwrap();
                    Ok(())
                },
                move || {
                    work_ran.store(true, Ordering::SeqCst);
                },
                |_| panic!("unstarted work needs no cleanup"),
                Duration::ZERO,
            ),
            None
        );
        rx.recv().unwrap()();
        assert!(!ran.load(Ordering::SeqCst));
    }

    #[test]
    fn abandoned_running_focus_work_cleans_up_on_its_dispatch_thread() {
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let (cleaned_tx, cleaned_rx) = std::sync::mpsc::channel();
        let result = dispatch_and_wait(
            |task| {
                std::thread::spawn(task);
                // The work has already started before the receive timeout.
                started_rx.recv().unwrap();
                Ok(())
            },
            move || {
                let thread = std::thread::current().id();
                started_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                (42, thread)
            },
            move |(value, thread)| {
                assert_eq!(thread, std::thread::current().id());
                cleaned_tx.send(value).unwrap();
            },
            Duration::ZERO,
        );
        assert!(result.is_none());
        release_tx.send(()).unwrap();
        assert_eq!(cleaned_rx.recv_timeout(Duration::from_secs(1)).unwrap(), 42);
    }

    #[test]
    fn completed_focus_work_delivers_its_result_without_cleanup() {
        assert_eq!(
            dispatch_and_wait(
                |task| {
                    std::thread::spawn(task);
                    Ok(())
                },
                || 42,
                |_| panic!("delivered work must remain in effect"),
                Duration::from_secs(1),
            ),
            Some(42)
        );
    }
}
