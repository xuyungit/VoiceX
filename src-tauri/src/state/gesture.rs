//! Hotkey edges shared by the Tauri session and the GPUI host.
use serde::{Deserialize, Serialize};
use std::time::Instant;

pub(crate) const COUNTDOWN_THRESHOLD_SECS: u32 = 30;

pub(crate) fn recording_minutes(user: u32, provider: Option<u32>) -> u32 {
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
    pub fn assistant_mode(self) -> &'static str {
        match self {
            Self::PushToTalk => "assistant_push_to_talk",
            Self::HandsFree => "assistant_hands_free",
        }
    }
}

/// A second press in hands-free mode is resolved on its release, not on key-down.
#[derive(Default, Clone, Copy, PartialEq, Debug)]
pub(crate) enum PressState {
    #[default]
    Up,
    First,
    Stop,
    Upgrade(Instant),
}

#[derive(Debug, PartialEq)]
pub(crate) enum Release {
    HandsFree,
    Finish,
    Translate,
    Ignore,
}

impl PressState {
    pub(crate) fn down(phase: HotkeySessionState, now: Instant, upgrade: bool) -> Self {
        match phase {
            HotkeySessionState::HandsFree if upgrade => Self::Upgrade(now),
            HotkeySessionState::HandsFree => Self::Stop,
            HotkeySessionState::Finalizing => Self::Up,
            _ => Self::First,
        }
    }

    pub(crate) fn held_in(self, phase: HotkeySessionState) -> bool {
        phase == HotkeySessionState::Pending && self == Self::First
    }

    pub(crate) fn release(
        &mut self,
        phase: HotkeySessionState,
        now: Instant,
        hold_ms: u64,
    ) -> Release {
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
