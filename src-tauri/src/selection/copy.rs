//! Copy fallback policy shared by the macOS and Windows selection readers.
//! Acquiring, verifying and restoring the actual clipboard stays platform-specific.

use std::thread;
use std::time::{Duration, Instant};

use super::{normalize_text, SelectionError};

pub(super) const MAX_SNAPSHOT_BYTES: usize = 32 * 1024 * 1024;
const COPY_TIMEOUT: Duration = Duration::from_millis(300);
const POLL_INTERVAL: Duration = Duration::from_millis(10);
// People often keep holding the reading hotkey until the HUD responds.
// A held modifier changes Cmd+C or Ctrl+C into a different shortcut.
const MODIFIER_TIMEOUT: Duration = Duration::from_secs(3);

pub(super) struct CopyReadOutcome {
    pub text: String,
    pub restored: bool,
}

pub(super) fn wait_for_modifier_release(
    cancelled: impl Fn() -> bool,
    held: impl Fn() -> bool,
) -> Result<(), SelectionError> {
    let deadline = Instant::now() + MODIFIER_TIMEOUT;
    loop {
        let down = held();
        if cancelled() {
            return Err(SelectionError::Cancelled);
        }
        if !down {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(SelectionError::ModifiersHeld);
        }
        thread::sleep(POLL_INTERVAL);
    }
}

/// Return the first observed revision so the caller can recheck exactly
/// that one. Never arm a delayed restore after cancellation or timeout.
pub(super) fn wait_for_copy<R: Eq + Copy>(
    before: R,
    revision: impl Fn() -> Option<R>,
    cancelled: impl Fn() -> bool,
    check_target: impl Fn() -> Result<(), SelectionError>,
) -> Result<R, SelectionError> {
    let deadline = Instant::now() + COPY_TIMEOUT;
    loop {
        if cancelled() {
            return Err(SelectionError::Cancelled);
        }
        let mut current = revision();
        let expired = Instant::now() >= deadline;
        if expired {
            check_target()?;
            // The foreground lookup may itself have waited on another thread.
            if current == Some(before) {
                current = revision();
            }
        }
        if let Some(observed) = poll_copy(before, current, expired)? {
            return Ok(observed);
        }
        thread::sleep(POLL_INTERVAL);
    }
}

/// An unchanged clipboard can mean an empty selection. A change first
/// observed after the deadline must not trigger the TTS clipboard fallback.
fn poll_copy<R: Eq>(
    before: R,
    current: Option<R>,
    expired: bool,
) -> Result<Option<R>, SelectionError> {
    match current {
        Some(now) if now == before && expired => Err(SelectionError::CopyTimeout),
        Some(now) if now == before => Ok(None),
        Some(now) if !expired => Ok(Some(now)),
        _ => Err(SelectionError::ClipboardSnapshotRefused(
            "unattributed clipboard change during copy".into(),
        )),
    }
}

pub(super) fn finish_copy(
    result: Result<CopyReadOutcome, SelectionError>,
    reported_empty: bool,
) -> Result<CopyReadOutcome, SelectionError> {
    let mut copied = match result {
        Err(SelectionError::CopyTimeout) if reported_empty => {
            return Err(SelectionError::NoSelection)
        }
        other => other?,
    };
    copied.text = normalize_text(&copied.text);
    if copied.text.is_empty() {
        return Err(SelectionError::NoSelection);
    }
    Ok(copied)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_change_is_neither_a_copy_result_nor_an_empty_selection() {
        assert_eq!(poll_copy(9, Some(9), false).unwrap(), None);
        assert_eq!(poll_copy(9, Some(10), false).unwrap(), Some(10));
        assert!(matches!(
            poll_copy(9, Some(9), true),
            Err(SelectionError::CopyTimeout)
        ));
        for current in [None, Some(10)] {
            let error = poll_copy(9, current, true).unwrap_err();
            assert!(matches!(
                finish_copy(Err(error), true),
                Err(SelectionError::ClipboardSnapshotRefused(_))
            ));
        }
        assert!(poll_copy(9, None, false).is_err());
    }

    #[test]
    fn empty_accessibility_result_only_reclassifies_a_silent_timeout() {
        assert!(matches!(
            finish_copy(Err(SelectionError::CopyTimeout), true),
            Err(SelectionError::NoSelection)
        ));
        assert!(matches!(
            finish_copy(Err(SelectionError::CopyTimeout), false),
            Err(SelectionError::CopyTimeout)
        ));
        let copied = finish_copy(
            Ok(CopyReadOutcome {
                text: " 甲\r\n乙 ".into(),
                restored: false,
            }),
            true,
        )
        .unwrap();
        assert_eq!(copied.text, "甲\n乙");
        assert!(!copied.restored);
    }

    #[test]
    fn a_new_copy_during_the_timeout_focus_check_is_not_a_silent_timeout() {
        let revision = std::cell::Cell::new(7);
        let result = wait_for_copy(
            7,
            || Some(revision.get()),
            || false,
            || {
                revision.set(8);
                Ok(())
            },
        );
        assert!(matches!(
            result,
            Err(SelectionError::ClipboardSnapshotRefused(_))
        ));
    }

    #[test]
    fn cancelling_as_the_hotkey_is_released_still_prevents_copy() {
        assert!(matches!(
            wait_for_modifier_release(|| true, || false),
            Err(SelectionError::Cancelled)
        ));
    }
}
