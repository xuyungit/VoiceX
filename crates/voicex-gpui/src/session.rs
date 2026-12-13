use crate::{
    Bus, Event,
    gesture::{self, HotkeySessionState as Phase, PressState, RecordingStyle, Release},
    trace,
};
use rdev::{EventType, Key};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use voicex_core::{local_asr::MAX_SECONDS, settings::AppSettings};

// Shorten live countdown trials without changing saved settings or WAV import.
const LAB_RECORDING_LIMIT_SECONDS: u32 = 60;

pub struct Timing {
    pub hold_ms: u64,
    pub seconds: u32,
}

impl From<&AppSettings> for Timing {
    fn from(settings: &AppSettings) -> Self {
        let minutes = gesture::recording_minutes(
            settings.max_recording_minutes,
            Some((MAX_SECONDS / 60) as u32),
        );
        Self {
            hold_ms: settings.hold_threshold_ms.into(),
            seconds: (minutes * 60).min(LAB_RECORDING_LIMIT_SECONDS),
        }
    }
}

// Only F8 dictation has a gesture. Buttons, files and the passive meter do not.
pub struct DictationKey {
    phase: Phase,
    press: PressState,
    hold_ms: u64,
    deadline: Instant,
}

impl DictationKey {
    pub fn new(at: Instant, hold_ms: u64) -> Self {
        Self {
            phase: Phase::Pending,
            press: PressState::down(Phase::Idle, at, false),
            hold_ms,
            deadline: at + Duration::from_millis(hold_ms),
        }
    }
    pub fn press_again(&mut self, at: Instant) {
        // Lab runs offline dictation with translation disabled.
        self.press = PressState::down(self.phase, at, false);
    }
    pub fn hold_elapsed(&mut self) -> bool {
        if !self.press.held_in(self.phase) {
            return false;
        }
        self.phase = Phase::PushToTalk;
        true
    }
    pub fn release(&mut self, at: Instant) -> Release {
        // The hook timestamps the edge even if the UI timer is still queued.
        if at >= self.deadline {
            self.hold_elapsed();
        }
        let action = self.press.release(self.phase, at, self.hold_ms);
        if action == Release::HandsFree {
            self.phase = Phase::HandsFree;
        }
        action
    }
    pub fn style(&self) -> RecordingStyle {
        match self.phase {
            Phase::PushToTalk => RecordingStyle::PushToTalk,
            _ => RecordingStyle::HandsFree,
        }
    }
    pub fn status(&self) -> &'static str {
        match self.phase {
            Phase::HandsFree => "免按录音中 · 再按一次 F8 结束 · Esc 取消",
            Phase::PushToTalk => "正在录音 · 松开 F8 开始识别 · Esc 取消",
            _ => "正在录音 · 点按免按，按住说话 · Esc 取消",
        }
    }
}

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
    use super::{Action::*, DictationKey, Duration, Instant, Keys, Release, Timing};
    use rdev::{EventType::*, Key::*};
    use voicex_core::settings::AppSettings;

    #[test]
    fn tap_survives_the_hold_timer_and_finishes_on_second_release() {
        let at = Instant::now();
        let mut key = DictationKey::new(at, 1000);
        let tap = at + Duration::from_millis(90);
        assert_eq!(key.release(tap), Release::HandsFree);
        assert!(!key.hold_elapsed());
        assert_eq!(key.release(tap), Release::Ignore);
        key.press_again(at + Duration::from_secs(2));
        assert_eq!(key.release(tap + Duration::from_secs(2)), Release::Finish);
        assert_eq!(key.style().assistant_mode(), "assistant_hands_free");
    }

    #[test]
    fn hold_finishes_even_when_timer_is_delayed() {
        let at = Instant::now();
        for fired in [true, false] {
            let mut key = DictationKey::new(at, 900);
            if fired {
                assert!(key.hold_elapsed());
            }
            assert_eq!(
                key.release(at + Duration::from_millis(900)),
                Release::Finish
            );
            assert_eq!(key.style().assistant_mode(), "assistant_push_to_talk");
        }
    }

    #[test]
    fn lab_recording_stops_at_one_minute_even_with_an_unlimited_setting() {
        let mut settings = AppSettings::default();
        assert_eq!(Timing::from(&settings).seconds, 60);
        for minutes in [0, 1, 2, 7] {
            settings.max_recording_minutes = minutes;
            assert_eq!(Timing::from(&settings).seconds, 60);
        }
    }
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
