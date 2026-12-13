use crate::{Bus, Event, trace};
use rdev::{EventType, Key};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

#[derive(Clone, Default)]
pub struct Hotkey {
    enabled: Arc<AtomicBool>,
    cancelling: Arc<AtomicBool>,
}

impl Hotkey {
    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }
    pub fn enable(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Release);
    }
    pub fn cancellable(&self, active: bool) {
        self.cancelling.store(active, Ordering::Release);
    }
}

// Remember ownership from key-down through auto-repeat and key-up. A toggle
// during a press must not split that press between the Lab and another app.
#[derive(Default)]
struct Keys {
    f8: Option<bool>,
    escape: Option<bool>,
}

#[derive(Debug, PartialEq)]
enum Action {
    Pass,
    Swallow,
    Start,
    Finish,
    Cancel,
}

impl Keys {
    fn route(&mut self, event: EventType, enabled: bool, cancellable: bool) -> Action {
        use Action::*;
        use EventType::*;
        let (slot, down, capture, action) = match event {
            KeyPress(Key::F8) => (&mut self.f8, true, enabled, Start),
            KeyRelease(Key::F8) => (&mut self.f8, false, false, Finish),
            KeyPress(Key::Escape) => {
                let capture = enabled && (cancellable || self.f8 == Some(true));
                (&mut self.escape, true, capture, Cancel)
            }
            KeyRelease(Key::Escape) => (&mut self.escape, false, false, Swallow),
            _ => return Pass,
        };
        if !down {
            return if slot.take() == Some(true) {
                action
            } else {
                Pass
            };
        }
        match *slot {
            Some(true) => Swallow,
            Some(false) => Pass,
            None => {
                *slot = Some(capture);
                if capture { action } else { Pass }
            }
        }
    }
}

pub fn install(tx: Bus, gate: Hotkey, exclusive: bool) -> bool {
    #[cfg(target_os = "macos")]
    if !crate::platform::macos::can_listen(true) {
        let _ = tx.try_send(Event::HookError(
            "请允许 VoiceX Lab 输入监控后重新启动".into(),
        ));
        return false;
    }
    std::thread::spawn(move || {
        // Windows requires Fn. Each hook owns its state on its event thread.
        let keys = std::cell::RefCell::new(Keys::default());
        let input = tx.clone();
        let reset = Arc::new(AtomicBool::new(false));
        let interrupted = reset.clone();
        let handle = move |key: rdev::Event| {
            let mut keys = keys.borrow_mut();
            if interrupted.swap(false, Ordering::AcqRel) {
                *keys = Keys::default();
            }
            let event = match keys.route(
                key.event_type,
                gate.enabled(),
                gate.cancelling.load(Ordering::Acquire),
            ) {
                Action::Start => Event::Press(Instant::now()),
                Action::Finish => Event::Up(Instant::now()),
                Action::Cancel => Event::GlobalEscape,
                Action::Pass => return Some(key),
                Action::Swallow => return None,
            };
            input.try_send(event).err().map(|_| key)
        };
        let result = if exclusive {
            #[cfg(target_os = "macos")]
            {
                let notify = tx.clone();
                rdev::grab_with_tap_status(handle, move |reason, recovered| {
                    reset.store(true, Ordering::Release);
                    trace::mark(
                        0,
                        format!("hook_interrupted {reason} recovered={recovered}"),
                    );
                    let _ = notify.try_send(Event::HookInterrupted(recovered));
                })
                .map_err(|e| format!("{e:?}"))
            }
            #[cfg(windows)]
            {
                rdev::grab(handle).map_err(|e| format!("{e:?}"))
            }
        } else {
            // The Phase 0B meter remains a passive listener.
            rdev::listen(move |key| {
                handle(key);
            })
            .map_err(|e| format!("{e:?}"))
        };
        trace::mark(0, format!("hook_exit {result:?}"));
        let _ = tx.try_send(Event::HookError(format!("全局热键已停止 {result:?}")));
    });
    true
}

#[cfg(test)]
mod tests {
    use super::{Action::*, Keys};
    use rdev::{EventType::*, Key::*};
    #[test]
    fn ownership_lasts_until_key_up_including_repeat() {
        let mut keys = Keys::default();
        assert_eq!(keys.route(KeyPress(F8), true, false), Start);
        assert_eq!(keys.route(KeyPress(F8), true, true), Swallow);
        assert_eq!(keys.route(KeyRelease(F8), false, false), Finish);
        assert_eq!(keys.route(KeyPress(F8), false, false), Pass);
        assert_eq!(keys.route(KeyPress(F8), true, false), Pass);
        assert_eq!(keys.route(KeyRelease(F8), true, false), Pass);
    }
    #[test]
    fn escape_belongs_to_the_current_session_only() {
        let mut keys = Keys::default();
        assert_eq!(keys.route(KeyPress(Escape), true, false), Pass);
        assert_eq!(keys.route(KeyRelease(Escape), true, true), Pass);
        assert_eq!(keys.route(KeyPress(F8), true, false), Start);
        assert_eq!(keys.route(KeyPress(Escape), true, false), Cancel);
        assert_eq!(keys.route(KeyRelease(Escape), true, false), Swallow);
        assert_eq!(keys.route(KeyRelease(F8), true, false), Finish);
        assert_eq!(keys.route(KeyPress(Escape), true, true), Cancel);
        assert_eq!(keys.route(KeyRelease(Escape), false, false), Swallow);
        assert_eq!(keys.route(KeyPress(KeyA), true, true), Pass);
    }
}
