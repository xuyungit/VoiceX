//! Guard the interval between choosing an input destination and posting Ctrl+V.

use super::{InjectionGuard, InjectorError};

pub(super) use crate::win_clipboard::ClipboardTarget as Target;
use crate::win_clipboard::same_revision;

/// A Win32 edit can silently drop WM_PASTE if a clipboard listener has
/// the lock. On contention, allow a handoff between readers (e.g. Explorer)
/// and sample again. Never hold the lock across the shortcut or replay it.
#[cfg(target_os = "windows")]
pub(super) fn wait_for_readers(guard: &InjectionGuard) -> Result<(), InjectorError> {
    use crate::win_clipboard::{OPEN_RETRY_INTERVAL, OpenClipboardGuard};
    use std::time::{Duration, Instant};

    if OpenClipboardGuard::open(Duration::ZERO).is_ok() {
        return Ok(());
    }
    let deadline = Instant::now() + Duration::from_millis(200);
    let wait = || {
        OpenClipboardGuard::open(deadline.saturating_duration_since(Instant::now()))
            .map(drop)
            .map_err(InjectorError::ClipboardError)
    };
    wait()?;
    guard.sleep(OPEN_RETRY_INTERVAL)?;
    wait()
}

/// Only compare revisions after acquiring the write lock. A copy that
/// happened while waiting for a clipboard manager must also win.
#[cfg(target_os = "windows")]
pub(super) fn restore(backup: crate::win_clipboard::ClipboardSnapshot, written: u32) {
    use crate::win_clipboard::{OpenClipboardGuard, sequence_number};
    let result = OpenClipboardGuard::open_for_write(std::time::Duration::from_secs(1)).and_then(
        |clipboard| {
            let current = sequence_number();
            let restore = same_revision(written, current);
            log::info!(
                "clipboard_sequence stage=restore written={written} current={current} restore={restore}"
            );
            if restore {
                backup.restore(&clipboard)?;
            }
            Ok(())
        },
    );
    if let Err(err) = result {
        log::warn!("Failed to restore clipboard after injection: {err}");
    }
}

/// Only the original clipboard, while locked for writing, can be accepted
/// without a usable revision. A failed enumeration never proves emptiness.
pub(super) fn check_locked_sequence(
    before: u32,
    after_render: Option<u32>,
    current: u32,
    is_empty: impl FnOnce() -> Result<bool, String>,
) -> Result<(), InjectorError> {
    let (stage, expected) = match after_render {
        Some(sequence) => ("write", sequence),
        None => ("open", before),
    };
    log::info!(
        "clipboard_sequence stage={stage} before={before} expected={expected} current={current}"
    );
    if before != 0 && same_revision(expected, current) {
        return Ok(());
    }
    if before == 0 && expected == 0 && current == 0 {
        let empty = is_empty().map_err(InjectorError::ClipboardError)?;
        log::info!("clipboard_sequence stage={stage} zero_sequence=true empty={empty}");
        if empty {
            return Ok(());
        }
        return Err(InjectorError::ClipboardError(
            "Clipboard sequence unavailable for non-empty clipboard".into(),
        ));
    }
    Err(InjectorError::ClipboardError(
        "Clipboard changed while preparing paste".into(),
    ))
}

pub(super) fn check(
    guard: &InjectionGuard,
    target: Option<Target>,
    sequence: u32,
    read_target: impl FnOnce() -> Option<Target>,
    read_sequence: impl FnOnce() -> u32,
) -> Result<(), InjectorError> {
    let current = read_target();
    let revision = read_sequence();
    log::info!("clipboard_sequence stage=paste written={sequence} current={revision}");
    check_target(guard, target, current)?;
    if !same_revision(sequence, revision) {
        return Err(InjectorError::ClipboardError(
            "Clipboard changed while preparing paste".into(),
        ));
    }
    Ok(())
}

pub(super) fn check_target(
    guard: &InjectionGuard,
    target: Option<Target>,
    current: Option<Target>,
) -> Result<(), InjectorError> {
    guard.check_cancelled()?;
    if target.is_none() || current != target {
        return Err(InjectorError::FocusTargetMismatch(
            "Windows input destination changed or is unavailable".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    const TARGET: Option<Target> = Some(Target {
        process_id: 17,
        window: 7,
        focus: 9,
    });

    #[test]
    fn zero_sequence_requires_confirmed_empty_at_open_and_before_write() {
        for rendered in [None, Some(0)] {
            let verify = |empty| check_locked_sequence(0, rendered, 0, || empty);
            assert!(verify(Ok(true)).is_ok());
            assert!(verify(Ok(false)).is_err());
            assert!(verify(Err("enumeration failed".into())).is_err());
        }
        // Dispatch still requires a real revision.
        assert!(check(&InjectionGuard::default(), TARGET, 0, || TARGET, || 0).is_err());
    }

    #[test]
    fn a_changed_sequence_cannot_claim_the_empty_clipboard_exception() {
        for (before, rendered, current) in [
            (0, None, 1),
            (1, None, 0),
            (1, None, 2),
            (0, Some(1), 1),
            (1, Some(0), 0),
            (1, Some(2), 3),
        ] {
            assert!(check_locked_sequence(before, rendered, current, || Ok(true)).is_err());
        }
        assert!(check_locked_sequence(1, None, 1, || panic!()).is_ok());
        // Delayed rendering can advance the sequence under the same lock.
        assert!(check_locked_sequence(1, Some(2), 2, || panic!()).is_ok());
    }

    #[test]
    fn paste_requires_the_same_foreground_window_and_focused_control() {
        let guard = InjectionGuard::default();
        let verify = |current| check(&guard, TARGET, 10, || current, || 10);
        assert!(verify(TARGET).is_ok());
        for (window, focus) in [(8, 9), (7, 12)] {
            let result = verify(Some(Target {
                process_id: 17,
                window,
                focus,
            }));
            assert!(matches!(result, Err(InjectorError::FocusTargetMismatch(_))));
        }
        assert!(verify(None).is_err());
        assert!(check(&guard, None, 10, || None, || 10).is_err());
    }

    #[test]
    fn a_new_copy_even_of_identical_text_prevents_paste_and_restore() {
        let result = check(&InjectionGuard::default(), TARGET, 10, || TARGET, || 11);
        assert!(matches!(result, Err(InjectorError::ClipboardError(_))));
        assert!(!same_revision(10, 11));
        assert!(!same_revision(0, 0));
        assert!(same_revision(10, 10));
    }

    #[test]
    fn escape_during_the_last_focus_lookup_cancels_before_dispatch() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        let guard = InjectionGuard::new(move || flag.load(Ordering::SeqCst));
        let lookup = || {
            cancelled.store(true, Ordering::SeqCst);
            TARGET
        };
        let result = check(&guard, TARGET, 10, lookup, || 10);
        assert!(matches!(result, Err(InjectorError::Cancelled)));
    }
}
