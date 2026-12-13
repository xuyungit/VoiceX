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
    pub(crate) fn failure_notice(self) -> Option<&'static str> {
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
