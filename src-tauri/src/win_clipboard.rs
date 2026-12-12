//! Shared Windows clipboard snapshot. The capture policy runs in unit tests
//! on all hosts. Only the handle conversions and OS calls require Win32.
mod formats;
#[cfg(target_os = "windows")]
mod native;

use formats::{plan_formats, FormatPlan};
#[cfg(target_os = "windows")]
pub(crate) use native::*;
use std::time::Duration;

const MAX_SNAPSHOT_BYTES: usize = 32 * 1024 * 1024;
const SNAPSHOT_TIME_BUDGET: Duration = Duration::from_millis(1500);

/// Empty means a successful enumeration returned no formats. Never turn
/// an unreadable format into an empty or partial snapshot.
pub(crate) struct ClipboardSnapshot {
    formats: Vec<(u32, Vec<u8>)>,
}

impl ClipboardSnapshot {
    fn capture_with(
        listed: &[u32],
        mut remaining: usize,
        elapsed: impl Fn() -> Duration,
        mut read: impl FnMut(u32, usize) -> Result<Vec<u8>, String>,
    ) -> Result<Self, String> {
        let mut formats = Vec::with_capacity(listed.len());
        let check_time = || {
            if elapsed() > SNAPSHOT_TIME_BUDGET {
                Err(format!(
                    "clipboard rendering exceeded {} ms",
                    SNAPSHOT_TIME_BUDGET.as_millis()
                ))
            } else {
                Ok(())
            }
        };
        check_time()?;
        for (format, plan) in plan_formats(listed) {
            match plan {
                FormatPlan::Synthesized => continue,
                FormatPlan::Refuse(reason) => return Err(format!("{reason}: {format}")),
                FormatPlan::Memory | FormatPlan::EnhMetaFile => {}
            }
            let bytes = read(format, remaining)?;
            // GetClipboardData may synchronously render even the last format.
            check_time()?;
            remaining = remaining
                .checked_sub(bytes.len())
                .ok_or_else(|| "clipboard exceeds snapshot size limit".to_string())?;
            formats.push((format, bytes));
        }
        Ok(Self { formats })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use formats::cf;
    use std::cell::Cell;

    const TEXT: u32 = 13;
    const FILES: u32 = 15;
    const HTML: u32 = 0xc001;
    const RTF: u32 = 0xc002;

    #[test]
    fn only_a_successfully_enumerated_empty_clipboard_can_restore_as_empty() {
        let capture = |formats: &[u32]| {
            ClipboardSnapshot::capture_with(
                formats,
                MAX_SNAPSHOT_BYTES,
                || Duration::ZERO,
                |format, _| {
                    if format == TEXT {
                        Ok(vec![0, 0])
                    } else {
                        Err("unreadable".into())
                    }
                },
            )
        };
        assert!(capture(&[]).unwrap().formats.is_empty());
        assert_eq!(capture(&[TEXT]).unwrap().formats, [(TEXT, vec![0, 0])]);
        assert!(capture(&[FILES]).is_err());
        assert!(capture(&[TEXT, HTML]).is_err());
        assert!(capture(&[TEXT, cf::OWNERDISPLAY]).is_err());
    }

    #[test]
    fn mixed_payloads_keep_their_bytes_and_priority_without_duplicate_bitmaps() {
        let listed = [
            HTML,
            RTF,
            TEXT,
            FILES,
            cf::DIBV5,
            cf::BITMAP,
            cf::DIB,
            cf::ENHMETAFILE,
        ];
        let retained = [HTML, RTF, TEXT, FILES, cf::DIBV5, cf::ENHMETAFILE];
        let mut calls = 0;
        let snapshot = ClipboardSnapshot::capture_with(
            &listed,
            MAX_SNAPSHOT_BYTES,
            || Duration::ZERO,
            |format, remaining| {
                assert_eq!(remaining, MAX_SNAPSHOT_BYTES - calls * 4);
                calls += 1;
                Ok(format.to_le_bytes().to_vec())
            },
        )
        .unwrap();
        assert_eq!(
            snapshot.formats,
            retained.map(|f| (f, f.to_le_bytes().to_vec()))
        );
    }

    #[test]
    fn snapshot_budget_is_shared_across_formats() {
        let capture = |limit| {
            ClipboardSnapshot::capture_with(
                &[TEXT, HTML],
                limit,
                || Duration::ZERO,
                |_, _| Ok(vec![0; 2]),
            )
        };
        assert!(capture(4).is_ok());
        assert!(capture(3).is_err());
    }

    #[test]
    fn rendering_the_last_format_can_also_exhaust_the_time_budget() {
        let clock = Cell::new(Duration::ZERO);
        let result = ClipboardSnapshot::capture_with(
            &[TEXT],
            MAX_SNAPSHOT_BYTES,
            || clock.get(),
            |_, _| {
                clock.set(SNAPSHOT_TIME_BUDGET + Duration::from_millis(1));
                Ok(vec![0, 0])
            },
        );
        assert!(result.is_err());
    }
}
