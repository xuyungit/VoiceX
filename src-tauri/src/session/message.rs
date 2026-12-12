use crate::{
    asr::{AsrEvent, AsrFailure},
    audio::AudioCaptureHandle,
    state::{ProcessingIntent, RecordingStyle},
};

/// What the injector can tell of typing a final text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InjectionOutcome {
    /// The input calls all went out. Whether the focused control took the
    /// text is not observable, so this is as close to "typed" as it gets.
    Dispatched,
    /// Typing failed, before any input or part-way through: the user does not
    /// have the whole text where they were typing.
    Failed,
    /// The original clipboard could not be backed up. No paste was sent.
    ClipboardSnapshotRefused,
    /// Nothing was typed, and nothing went wrong: the injection was cancelled,
    /// or there was no text.
    NotAttempted,
}

impl InjectionOutcome {
    pub(super) fn failure_notice(self) -> Option<&'static str> {
        match self {
            Self::Failed => Some("injection_failed"),
            Self::ClipboardSnapshotRefused => Some("injection_clipboard_refused"),
            Self::Dispatched | Self::NotAttempted => None,
        }
    }
}

impl From<&crate::injector::DispatchOutcome> for InjectionOutcome {
    fn from(outcome: &crate::injector::DispatchOutcome) -> Self {
        use crate::injector::DispatchOutcome;
        match outcome {
            DispatchOutcome::CommandsPosted => Self::Dispatched,
            DispatchOutcome::Failed {
                code: "clipboard_snapshot_refused",
            } => Self::ClipboardSnapshotRefused,
            DispatchOutcome::PartialOrUncertain | DispatchOutcome::Failed { .. } => Self::Failed,
            DispatchOutcome::CancelledBeforeDispatch => Self::NotAttempted,
        }
    }
}

/// Why the microphone could not be opened, as far as the user can act on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioStartFailure {
    /// No input device is connected at all.
    NoInputDevice,
    /// A device exists but could not be opened.
    Other,
}

impl AudioStartFailure {
    /// Stable code read by the HUD (`hud.ts`, error code messages).
    pub fn hud_code(self) -> &'static str {
        match self {
            Self::NoInputDevice => "no_input_device",
            Self::Other => "audio_start_failed",
        }
    }
}

#[derive(Debug, Clone)]
pub enum CancelReason {
    EscapeKey,
}

#[derive(Debug)]
pub enum SessionMessage {
    HotkeyPressed,
    HotkeyReleased,
    HoldThresholdReached {
        audio_epoch: u64,
    },
    CancelSession(CancelReason),
    RecordingCountdownTick {
        audio_epoch: u64,
        remaining: u32,
    },
    RecordingTimeout {
        audio_epoch: u64,
    },
    FinalizeHideReady {
        audio_epoch: u64,
    },
    ErrorDisplayDone {
        audio_epoch: u64,
    },
    AsrEvent {
        audio_epoch: u64,
        event: AsrEvent,
    },
    AsrStreamFinished {
        audio_epoch: u64,
        error: Option<AsrFailure>,
    },
    CorrectingStop { injection_epoch: u64 },
    ApplySettings {
        input_device_uid: Option<String>,
        replacement_rules: Vec<crate::commands::settings::ReplacementRule>,
    },
    AsrFinalTimeout { audio_epoch: u64 },
    RetryAsrStartup { audio_epoch: u64 },
    RetryAsrReconnect { audio_epoch: u64 },
    AudioStarted {
        audio_epoch: u64,
        handle: AudioCaptureHandle,
        is_batch: bool,
    },
    AudioInputReady { audio_epoch: u64 },
    OpeningSilenceChanged { audio_epoch: u64, device: Option<String> },
    AudioInputTimedOut { audio_epoch: u64 },
    AudioReadyCueFinished { audio_epoch: u64 },
    FailedAsrHistoryWriteError { audio_epoch: u64 },
    AudioStartFailed {
        audio_epoch: u64,
        kind: AudioStartFailure,
        reason: String,
    },
    AudioStopFailed {
        audio_epoch: u64,
        reason: String,
    },
    BatchAsrDone {
        text: String,
        model_name: Option<String>,
        audio_epoch: u64,
    },
    BatchAsrFailed {
        reason: String,
        audio_epoch: u64,
    },
    AsrRefinementDone {
        text: Option<String>,
        model_name: Option<String>,
        audio_epoch: u64,
    },
    AsrRefinementFailed {
        reason: String,
        audio_epoch: u64,
    },
    InjectDone {
        text: String,
        corrected: bool,
        llm_invoked: bool,
        recording_style: Option<RecordingStyle>,
        duration_ms: Option<u64>,
        audio_path: Option<String>,
        original_for_history: Option<String>,
        injection_epoch: u64,
        intent: ProcessingIntent,
        outcome: InjectionOutcome,
        target_app: Option<crate::foreground_app::TargetAppIdentity>,
    },
}
