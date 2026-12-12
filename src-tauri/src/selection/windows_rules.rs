//! Platform-independent decisions for the Windows selection reader.

use super::SelectionError;
use crate::win_clipboard::{same_revision, ClipboardTarget};

pub(super) fn check_copy_target(
    target: ClipboardTarget,
    current: Option<ClipboardTarget>,
    cancelled: bool,
) -> Result<(), SelectionError> {
    if cancelled {
        return Err(SelectionError::Cancelled);
    }
    if current != Some(target) {
        return Err(SelectionError::ForegroundChanged);
    }
    Ok(())
}

/// A silent timeout can mean an empty selection. A change first observed
/// after the deadline is ambiguous and must not trigger clipboard reading.
pub(super) fn poll_copy(
    before: u32,
    current: u32,
    expired: bool,
) -> Result<Option<u32>, SelectionError> {
    if current == 0 || (expired && current != before) {
        return Err(SelectionError::ClipboardSnapshotRefused(
            "unattributed clipboard change after Ctrl+C".into(),
        ));
    }
    if expired {
        return Err(SelectionError::CopyTimeout);
    }
    Ok((current != before).then_some(current))
}

/// The first change after Ctrl+C may also come from another application.
/// Refuse ambiguous data before reading it or restoring an older snapshot.
pub(super) fn check_copy_result(
    target: ClipboardTarget,
    owner_pid: Option<u32>,
    observed: u32,
    locked: u32,
) -> Result<(), SelectionError> {
    if owner_pid != Some(target.process_id) || !same_revision(observed, locked) {
        return Err(SelectionError::ClipboardSnapshotRefused(
            "clipboard owner or revision changed during copy".into(),
        ));
    }
    Ok(())
}

/// Ctrl+C is an interrupt in terminals when nothing is selected. Only the
/// UI Automation path may read those controls; a failed read must not send
/// a keystroke that can terminate the foreground command or its children.
pub fn is_terminal_control(process_name: Option<&str>, class_name: Option<&str>) -> bool {
    process_name.is_some_and(|name| {
        [
            "WindowsTerminal.exe",
            "WindowsTerminalPreview.exe",
            "OpenConsole.exe",
            "conhost.exe",
            "cmd.exe",
            "powershell.exe",
            "pwsh.exe",
        ]
        .iter()
        .any(|terminal| name.eq_ignore_ascii_case(terminal))
    }) || class_name.is_some_and(|name| {
        ["TermControl", "ConsoleWindowClass"]
            .iter()
            .any(|terminal| name.eq_ignore_ascii_case(terminal))
    })
}

/// Whether the foreground process is out of reach because of its elevation.
///
/// User Interface Privilege Isolation stops a normal process from sending
/// input to, or reading the UI of, an elevated one — both the UI Automation
/// read and the synthesized Ctrl+C would fail, the latter silently. Only a
/// definite "target elevated, VoiceX not" blocks: when either side could not
/// be determined the read is attempted, and fails on its own terms if it must.
pub fn elevation_blocks_reading(target_elevated: Option<bool>, own_elevated: Option<bool>) -> bool {
    target_elevated == Some(true) && own_elevated == Some(false)
}

/// The text of a UI Automation selection. Most controls report one range;
/// Word and a few others allow several disjoint ones, read in order, one per
/// line. An empty range is the caret, not a selection.
pub fn join_selection_ranges(ranges: Vec<String>) -> String {
    ranges
        .into_iter()
        .filter(|range| !range.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The name of a UI Automation control type id, for the diagnostic probe —
/// the counterpart of the macOS `AXRole`.
pub fn control_type_name(id: i32) -> String {
    const NAMES: [&str; 41] = [
        "Button",
        "Calendar",
        "CheckBox",
        "ComboBox",
        "Edit",
        "Hyperlink",
        "Image",
        "ListItem",
        "List",
        "Menu",
        "MenuBar",
        "MenuItem",
        "ProgressBar",
        "RadioButton",
        "ScrollBar",
        "Slider",
        "Spinner",
        "StatusBar",
        "Tab",
        "TabItem",
        "Text",
        "ToolBar",
        "ToolTip",
        "Tree",
        "TreeItem",
        "Custom",
        "Group",
        "Thumb",
        "DataGrid",
        "DataItem",
        "Document",
        "SplitButton",
        "Window",
        "Pane",
        "Header",
        "HeaderItem",
        "Table",
        "TitleBar",
        "Separator",
        "SemanticZoom",
        "AppBar",
    ];
    id.checked_sub(50_000)
        .and_then(|index| usize::try_from(index).ok())
        .and_then(|index| NAMES.get(index))
        .map(|name| name.to_string())
        .unwrap_or_else(|| format!("ControlType{id}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: ClipboardTarget = ClipboardTarget {
        process_id: 5,
        window: 7,
        focus: 11,
    };

    #[test]
    fn copy_rechecks_cancellation_window_and_control_after_rendering() {
        assert!(check_copy_target(TARGET, Some(TARGET), false).is_ok());
        assert!(matches!(
            check_copy_target(TARGET, Some(TARGET), true),
            Err(SelectionError::Cancelled)
        ));
        for current in [
            None,
            Some(ClipboardTarget {
                window: 8,
                ..TARGET
            }),
            Some(ClipboardTarget {
                focus: 12,
                ..TARGET
            }),
            Some(ClipboardTarget {
                process_id: 6,
                ..TARGET
            }),
        ] {
            assert!(matches!(
                check_copy_target(TARGET, current, false),
                Err(SelectionError::ForegroundChanged)
            ));
        }
    }

    #[test]
    fn a_late_change_is_neither_a_copy_result_nor_an_empty_selection() {
        assert_eq!(poll_copy(9, 9, false).unwrap(), None);
        assert_eq!(poll_copy(9, 10, false).unwrap(), Some(10));
        assert!(matches!(
            poll_copy(9, 9, true),
            Err(SelectionError::CopyTimeout)
        ));
        assert!(matches!(
            poll_copy(9, 10, true),
            Err(SelectionError::ClipboardSnapshotRefused(_))
        ));
        assert!(poll_copy(9, 0, false).is_err());
    }

    #[test]
    fn unverified_or_replaced_copies_cannot_be_read_or_restored() {
        assert!(check_copy_result(TARGET, Some(5), 12, 12).is_ok());
        for (owner, observed, locked) in [
            (None, 12, 12),
            (Some(6), 12, 12),
            (Some(5), 12, 13),
            (Some(5), 0, 0),
        ] {
            assert!(matches!(
                check_copy_result(TARGET, owner, observed, locked),
                Err(SelectionError::ClipboardSnapshotRefused(_))
            ));
        }
    }

    #[test]
    fn terminal_controls_must_not_receive_a_copy_shortcut() {
        assert!(is_terminal_control(
            Some("WindowsTerminal.exe"),
            Some("TermControl")
        ));
        assert!(is_terminal_control(Some("WINDOWSTERMINAL.EXE"), None));
        assert!(is_terminal_control(Some("OpenConsole.exe"), None));
        assert!(is_terminal_control(Some("pwsh.exe"), None));
        assert!(is_terminal_control(None, Some("TermControl")));
        assert!(is_terminal_control(None, Some("ConsoleWindowClass")));
    }

    #[test]
    fn ordinary_controls_keep_copy_compatibility() {
        assert!(!is_terminal_control(Some("notepad.exe"), Some("Edit")));
        assert!(!is_terminal_control(
            Some("msedge.exe"),
            Some("Chrome_RenderWidgetHostHWND")
        ));
        assert!(!is_terminal_control(None, None));
    }

    #[test]
    fn only_a_definite_elevated_target_blocks_the_read() {
        assert!(elevation_blocks_reading(Some(true), Some(false)));
        // VoiceX elevated too: same privilege, nothing in the way.
        assert!(!elevation_blocks_reading(Some(true), Some(true)));
        assert!(!elevation_blocks_reading(Some(false), Some(false)));
        // Unknown on either side is not evidence.
        assert!(!elevation_blocks_reading(None, Some(false)));
        assert!(!elevation_blocks_reading(Some(true), None));
    }

    #[test]
    fn selection_ranges_are_read_in_order_and_carets_dropped() {
        assert_eq!(join_selection_ranges(vec!["one".to_string()]), "one");
        assert_eq!(
            join_selection_ranges(vec![
                "first".to_string(),
                String::new(),
                "second".to_string()
            ]),
            "first\nsecond"
        );
        assert_eq!(join_selection_ranges(vec![String::new()]), "");
        assert_eq!(join_selection_ranges(Vec::new()), "");
    }

    #[test]
    fn control_types_are_named_like_the_uia_constants() {
        assert_eq!(control_type_name(50_000), "Button");
        assert_eq!(control_type_name(50_004), "Edit");
        assert_eq!(control_type_name(50_030), "Document");
        assert_eq!(control_type_name(50_040), "AppBar");
        assert_eq!(control_type_name(50_041), "ControlType50041");
        assert_eq!(control_type_name(0), "ControlType0");
    }
}
