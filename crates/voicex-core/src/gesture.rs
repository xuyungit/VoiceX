//! Hotkey edges shared by the Tauri session and the GPUI host.
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// Processing intent for the current session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessingIntent {
    Assistant,
    TranslateEn,
}

impl Default for ProcessingIntent {
    fn default() -> Self {
        Self::Assistant
    }
}

impl ProcessingIntent {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Assistant => "assistant",
            Self::TranslateEn => "translate_en",
        }
    }
}

/// Translation trigger mode
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TranslationTriggerMode {
    Off,
    DoubleTap,
}

impl Default for TranslationTriggerMode {
    fn default() -> Self {
        Self::DoubleTap
    }
}

impl TranslationTriggerMode {
    pub fn window(self, enabled: bool, ms: u64) -> Option<Duration> {
        (enabled && self == Self::DoubleTap && ms > 0).then(|| Duration::from_millis(ms))
    }

    pub fn from_str(value: &str) -> Self {
        match value {
            "off" => Self::Off,
            _ => Self::DoubleTap,
        }
    }
}

pub const COUNTDOWN_THRESHOLD_SECS: u32 = 30;

pub fn recording_minutes(user: u32, provider: Option<u32>) -> u32 {
    match provider {
        Some(limit) if user == 0 => limit,
        Some(limit) => user.min(limit),
        None => user,
    }
}

/// Recording session state
#[derive(Default, Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum HotkeySessionState {
    #[default]
    Idle,
    Pending,
    PushToTalk,
    HandsFree,
    Finalizing,
}

/// Recording style
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum RecordingStyle {
    PushToTalk,
    HandsFree,
}

impl RecordingStyle {
    pub fn history_mode(self, intent: ProcessingIntent) -> &'static str {
        match (intent, self) {
            (ProcessingIntent::Assistant, Self::PushToTalk) => "assistant_push_to_talk",
            (ProcessingIntent::Assistant, Self::HandsFree) => "assistant_hands_free",
            (ProcessingIntent::TranslateEn, Self::PushToTalk) => "translate_en_push_to_talk",
            (ProcessingIntent::TranslateEn, Self::HandsFree) => "translate_en_hands_free",
        }
    }
}

/// A second press in hands-free mode is resolved on its release, not on key-down.
#[derive(Default, Clone, Copy, PartialEq, Debug)]
pub enum PressState {
    #[default]
    Up,
    First,
    Stop,
    Upgrade(Instant),
}

#[derive(Debug, PartialEq)]
pub enum Release {
    HandsFree,
    Finish,
    Translate,
    Ignore,
}

impl PressState {
    pub fn down(
        phase: HotkeySessionState,
        now: Instant,
        upgrade_deadline: Option<Instant>,
    ) -> Self {
        match phase {
            HotkeySessionState::HandsFree if upgrade_deadline.is_some_and(|end| now <= end) => {
                Self::Upgrade(now)
            }
            HotkeySessionState::HandsFree => Self::Stop,
            HotkeySessionState::Finalizing => Self::Up,
            _ => Self::First,
        }
    }

    pub fn held_in(self, phase: HotkeySessionState) -> bool {
        phase == HotkeySessionState::Pending && self == Self::First
    }

    pub fn release(&mut self, phase: HotkeySessionState, now: Instant, hold_ms: u64) -> Release {
        use HotkeySessionState::*;
        match (phase, std::mem::take(self)) {
            (Pending, _) => Release::HandsFree,
            (PushToTalk, _) => Release::Finish,
            (HandsFree, Self::Upgrade(start))
                if now.saturating_duration_since(start).as_millis() < u128::from(hold_ms) =>
            {
                Release::Translate
            }
            (HandsFree, Self::Stop | Self::Upgrade(_)) => Release::Finish,
            _ => Release::Ignore,
        }
    }
}
