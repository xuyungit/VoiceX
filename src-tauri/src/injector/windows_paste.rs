//! Guard the interval between choosing an input destination and posting Ctrl+V.

use super::{InjectionGuard, InjectorError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Target {
    window: usize,
    focus: usize,
}

#[cfg(target_os = "windows")]
impl Target {
    pub(super) fn current() -> Option<Self> {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetForegroundWindow, GetGUIThreadInfo, GUITHREADINFO,
        };
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..unsafe { std::mem::zeroed() }
        };
        // Thread zero asks for the foreground input queue. Also compare the
        // top-level HWND since a foreground transition can straddle the call.
        if unsafe { GetGUIThreadInfo(0, &mut info) } == 0
            || info.hwndActive.is_null()
            || info.hwndActive != unsafe { GetForegroundWindow() }
        {
            return None;
        }
        Some(Self {
            window: info.hwndActive as usize,
            focus: info.hwndFocus as usize,
        })
    }
}

pub(super) fn owns_clipboard(written: u32, current: u32) -> bool {
    written != 0 && written == current
}

/// Only compare revisions after acquiring the write lock. A copy that
/// happened while waiting for a clipboard manager must also win.
#[cfg(target_os = "windows")]
pub(super) fn restore(backup: crate::win_clipboard::ClipboardSnapshot, written: u32) {
    use crate::win_clipboard::{sequence_number, OpenClipboardGuard};
    let result = OpenClipboardGuard::open_for_write(std::time::Duration::from_secs(1)).and_then(
        |clipboard| {
            if owns_clipboard(written, sequence_number()) {
                backup.restore(&clipboard)?;
            }
            Ok(())
        },
    );
    if let Err(err) = result {
        log::warn!("Failed to restore clipboard after injection: {err}");
    }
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
    guard.check_cancelled()?;
    if target.is_none() || current != target {
        return Err(InjectorError::FocusTargetMismatch(
            "Windows paste destination changed or is unavailable".into(),
        ));
    }
    if !owns_clipboard(sequence, revision) {
        return Err(InjectorError::ClipboardError(
            "Clipboard changed while preparing paste".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    const TARGET: Option<Target> = Some(Target {
        window: 7,
        focus: 9,
    });

    #[test]
    fn paste_requires_the_same_foreground_window_and_focused_control() {
        let guard = InjectionGuard::default();
        let verify = |current| check(&guard, TARGET, 10, || current, || 10);
        assert!(verify(TARGET).is_ok());
        for (window, focus) in [(8, 9), (7, 12)] {
            let result = verify(Some(Target { window, focus }));
            assert!(matches!(result, Err(InjectorError::FocusTargetMismatch(_))));
        }
        assert!(verify(None).is_err());
        assert!(check(&guard, None, 10, || None, || 10).is_err());
    }

    #[test]
    fn a_new_copy_even_of_identical_text_prevents_paste_and_restore() {
        let result = check(&InjectionGuard::default(), TARGET, 10, || TARGET, || 11);
        assert!(matches!(result, Err(InjectorError::ClipboardError(_))));
        assert!(!owns_clipboard(10, 11));
        assert!(!owns_clipboard(0, 0));
        assert!(owns_clipboard(10, 10));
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
