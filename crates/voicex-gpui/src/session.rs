use crate::gesture::{
    self, HotkeySessionState as Phase, PressState, ProcessingIntent, RecordingStyle, Release,
    TranslationTriggerMode,
};
use crate::i18n::tr;
use std::time::{Duration, Instant};
use voicex_core::settings::AppSettings;

#[derive(Clone, Copy)]
pub struct Timing {
    pub trigger: TranslationTriggerMode,
    pub window_ms: u32,
    pub translation: bool,
    pub hold_ms: u64,
    pub minutes: u32,
    pub provider_limit: Option<u32>,
    pub seconds: u32,
}

impl From<&AppSettings> for Timing {
    fn from(settings: &AppSettings) -> Self {
        let asr = crate::asr::AsrConfig::from(settings);
        let minutes = settings.max_recording_minutes;
        let provider_limit = asr.max_recording_minutes_limit();
        let effective = gesture::recording_minutes(minutes, provider_limit);
        Self {
            trigger: TranslationTriggerMode::from_str(&settings.translation_trigger_mode),
            window_ms: settings.double_tap_window_ms,
            translation: settings.translation_enabled,
            hold_ms: settings.hold_threshold_ms.into(),
            minutes,
            provider_limit,
            seconds: asr
                .recording_timeout_seconds(effective, 0)
                .min(u32::MAX.into()) as u32,
        }
    }
}

impl Timing {
    pub fn translation_hint(self, enabled: bool) -> &'static str {
        if !enabled {
            tr("翻译已关闭，快速点按两次会结束听写。")
        } else if self
            .trigger
            .window(enabled, self.window_ms.into())
            .is_none()
        {
            tr("双击翻译已关闭，可在「输入设置」中开启。")
        } else {
            tr("双击热键进入英文翻译，再按一次结束。")
        }
    }
    pub fn translation_window(self) -> Option<Duration> {
        self.trigger.window(self.translation, self.window_ms.into())
    }
}

// Only hotkey dictation has a gesture. Buttons, files and the passive meter do not.
pub struct DictationKey {
    phase: Phase,
    press: PressState,
    timing: Timing,
    intent: ProcessingIntent,
    upgrade_deadline: Option<Instant>,
    deadline: Instant,
}

impl DictationKey {
    pub fn new(at: Instant, timing: Timing) -> Self {
        Self {
            phase: Phase::Pending,
            press: PressState::down(Phase::Idle, at, None),
            timing,
            intent: ProcessingIntent::Assistant,
            upgrade_deadline: None,
            deadline: at + Duration::from_millis(timing.hold_ms),
        }
    }
    pub fn press_again(&mut self, at: Instant) {
        self.press = PressState::down(self.phase, at, self.upgrade_deadline);
    }
    #[cfg(any(windows, test))]
    pub fn awaiting_release(&self) -> bool {
        self.press != PressState::Up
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
        let action = self.press.release(self.phase, at, self.timing.hold_ms);
        match action {
            Release::HandsFree => {
                self.phase = Phase::HandsFree;
                self.upgrade_deadline = self.timing.translation_window().map(|window| at + window);
            }
            Release::Translate => {
                self.intent = ProcessingIntent::TranslateEn;
                self.upgrade_deadline = None;
            }
            _ => (),
        }
        action
    }
    pub fn intent(&self) -> ProcessingIntent {
        self.intent
    }
    pub fn history_mode(&self) -> &'static str {
        self.style().history_mode(self.intent)
    }
    fn style(&self) -> RecordingStyle {
        match self.phase {
            Phase::PushToTalk => RecordingStyle::PushToTalk,
            _ => RecordingStyle::HandsFree,
        }
    }
    pub fn status(&self, configured: bool) -> &'static str {
        match self.phase {
            Phase::HandsFree if self.intent == ProcessingIntent::TranslateEn => {
                if configured {
                    tr("英文翻译录音中 · 再按一次热键结束 · Esc 取消")
                } else {
                    tr("翻译未配置，将输入原文 · 请在「LLM」中填写模型和密钥 · Esc 取消")
                }
            }
            Phase::HandsFree => tr("免按录音中 · 再按一次热键 结束 · Esc 取消"),
            Phase::PushToTalk => tr("正在录音 · 松开热键结束 · Esc 取消"),
            _ => tr("正在录音 · 点按免按，按住说话 · Esc 取消"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use voicex_core::settings::AppSettings;

    #[test]
    fn tap_survives_the_hold_timer_and_finishes_on_second_release() {
        let at = Instant::now();
        let mut key = DictationKey::new(at, Timing::from(&AppSettings::default()));
        let tap = at + Duration::from_millis(90);
        assert!(key.awaiting_release());
        assert_eq!(key.release(tap), Release::HandsFree);
        assert!(!key.awaiting_release());
        assert!(!key.hold_elapsed());
        assert_eq!(key.release(tap), Release::Ignore);
        key.press_again(at + Duration::from_secs(2));
        assert_eq!(key.release(tap + Duration::from_secs(2)), Release::Finish);
        assert_eq!(key.history_mode(), "assistant_hands_free");
    }

    #[test]
    fn translation_uses_second_down_for_window_and_second_release_for_hold() {
        let start = Instant::now();
        let ms = |n| start + Duration::from_millis(n);
        for (gap, held, translate) in [(400, 999, true), (401, 50, false), (100, 1000, false)] {
            let mut key = DictationKey::new(start, Timing::from(&AppSettings::default()));
            assert_eq!(key.release(ms(80)), Release::HandsFree);
            key.press_again(ms(80 + gap));
            assert_eq!(key.intent(), ProcessingIntent::Assistant);
            let action = key.release(ms(80 + gap + held));
            if translate {
                assert_eq!(action, Release::Translate);
                assert_eq!(key.history_mode(), "translate_en_hands_free");
                assert!(key.status(false).contains("将输入原文"));
                assert!(!key.status(true).contains("未配置"));
                key.press_again(ms(100 + gap + held));
                assert_eq!(key.release(ms(150 + gap + held)), Release::Finish);
            } else {
                assert_eq!(action, Release::Finish);
                assert_eq!(key.intent(), ProcessingIntent::Assistant);
            }
        }
    }

    #[test]
    fn third_tap_stops_translation_and_disabled_translation_keeps_quick_stop() {
        let at = Instant::now();
        let ms = |n| at + Duration::from_millis(n);
        for (enabled, mode, window, upgrade) in [
            (true, "double_tap", 400, true),
            (false, "double_tap", 400, false),
            (true, "off", 400, false),
            (true, "double_tap", 0, false),
        ] {
            let settings = AppSettings {
                translation_enabled: enabled,
                translation_trigger_mode: mode.into(),
                double_tap_window_ms: window,
                ..AppSettings::default()
            };
            let mut key = DictationKey::new(at, Timing::from(&settings));
            assert_eq!(key.release(ms(60)), Release::HandsFree);
            key.press_again(ms(100));
            if upgrade {
                assert_eq!(key.release(ms(170)), Release::Translate);
                assert!(!key.hold_elapsed());
                key.press_again(ms(230));
            }
            assert_eq!(key.release(ms(300)), Release::Finish);
            assert_eq!(key.intent() == ProcessingIntent::TranslateEn, upgrade);
        }
    }

    #[test]
    fn hold_finishes_even_when_timer_is_delayed() {
        let at = Instant::now();
        for fired in [true, false] {
            let mut key = DictationKey::new(
                at,
                Timing {
                    hold_ms: 900,
                    ..Timing::from(&AppSettings::default())
                },
            );
            if fired {
                assert!(key.hold_elapsed());
            }
            assert_eq!(
                key.release(at + Duration::from_millis(900)),
                Release::Finish
            );
            assert_eq!(key.history_mode(), "assistant_push_to_talk");
        }
    }

    #[test]
    fn recording_duration_matches_the_original_input_settings() {
        #[derive(serde::Deserialize)]
        struct Cases {
            limit: Option<u32>,
            durations: Vec<(u32, u32)>,
            settings: Vec<AppSettings>,
        }
        let cases: Vec<Cases> = serde_json::from_str(include_str!(
            "../../../src/shared/recordingLimits.spec.json"
        ))
        .unwrap();
        assert_eq!(Timing::from(&AppSettings::default()).seconds, 300);
        for group in cases {
            for mut settings in group.settings {
                for &(configured, effective) in &group.durations {
                    settings.max_recording_minutes = configured;
                    let timing = Timing::from(&settings);
                    let reserve =
                        if matches!(settings.asr_provider_type.as_str(), "deepseek" | "tencent")
                            && group.limit == Some(effective)
                        {
                            2
                        } else {
                            0
                        };
                    assert_eq!(
                        (timing.minutes, timing.provider_limit),
                        (configured, group.limit)
                    );
                    assert_eq!(
                        timing.seconds,
                        effective * 60 - reserve,
                        "{}",
                        settings.asr_provider_type
                    );
                }
            }
        }
    }
}
