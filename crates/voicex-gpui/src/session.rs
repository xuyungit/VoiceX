use crate::gesture::{self, HotkeySessionState as Phase, PressState, RecordingStyle, Release};
use std::time::{Duration, Instant};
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

// Only hotkey dictation has a gesture. Buttons, files and the passive meter do not.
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
            Phase::HandsFree => "免按录音中 · 再按一次热键 结束 · Esc 取消",
            Phase::PushToTalk => "正在录音 · 松开热键 开始识别 · Esc 取消",
            _ => "正在录音 · 点按免按，按住说话 · Esc 取消",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DictationKey, Duration, Instant, Release, Timing};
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
}
