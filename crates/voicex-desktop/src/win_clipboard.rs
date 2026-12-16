//! Shared Windows clipboard snapshot. The capture policy runs in unit tests
//! on all hosts. Only the handle conversions and OS calls require Win32.
#[path = "win_clipboard/formats.rs"]
mod formats;
#[cfg(target_os = "windows")]
#[path = "win_clipboard/native.rs"]
mod native;

use formats::{FormatPlan, plan_formats};
#[cfg(target_os = "windows")]
pub(crate) use native::*;
use std::time::Duration;

const CF_UNICODETEXT: u32 = 13;
const CF_TEXT: u32 = 1;
const CF_OEMTEXT: u32 = 7;
const ENTERPRISE_MARKER: &str = "EnterpriseDataProtectionId";
const SNAPSHOT_TIME_BUDGET: Duration = Duration::from_millis(1500);

/// The foreground window and focused control bound before a shortcut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ClipboardTarget {
    pub process_id: u32,
    pub window: usize,
    pub focus: usize,
}

pub(crate) fn same_revision(written: u32, current: u32) -> bool {
    written != 0 && written == current
}

/// A delayed Unicode renderer can decline its first WM_RENDERFORMAT and
/// answer the next one. Never reopen the clipboard, retry a synthesized
/// text conversion, or repeat an input event.
fn retry_unicode_render(listed: &[u32], format: u32, error: u32, elapsed: Duration) -> bool {
    format == CF_UNICODETEXT
        && error == 0
        && elapsed < SNAPSHOT_TIME_BUDGET
        && listed
            .iter()
            .copied()
            .find(|id| matches!(*id, CF_TEXT | CF_OEMTEXT | CF_UNICODETEXT))
            == Some(CF_UNICODETEXT)
}

/// Windows can advertise EnterpriseDataProtectionId alongside ordinary text
/// but return NULL without an error. Only that absent marker has no payload
/// to restore. A real identifier, an access error or missing user data must
/// never be silently dropped.
fn missing_format(name: &str, error: u32) -> Result<Option<Vec<u8>>, String> {
    if error == 0 && name == ENTERPRISE_MARKER {
        return Ok(None);
    }
    Err(format!("unreadable format {name} (error {error})"))
}

/// Empty means a successful enumeration returned no formats.
pub(crate) struct ClipboardSnapshot {
    formats: Vec<(u32, Vec<u8>)>,
}

impl ClipboardSnapshot {
    /// Temporary text and the optional original contents to put back.
    /// Remote desktop needs a normal clipboard write that can be bridged.
    pub(crate) fn for_paste(
        text: &str,
        skip_restore: bool,
        capture: impl FnOnce() -> Result<Self, String>,
        register: impl Fn(&str) -> Option<u32>,
    ) -> Result<(Self, Option<Self>), String> {
        let bytes = text
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        let mut paste = Self {
            formats: vec![(CF_UNICODETEXT, bytes)],
        };
        if skip_restore {
            return Ok((paste, None));
        }

        let mut backup = capture()?;
        // Preserve the previous Windows exclusion policy on both writes.
        // Publish it first so a failed later format cannot expose the text.
        for name in ["CanIncludeInClipboardHistory", "CanUploadToCloudClipboard"] {
            let marker = register(name).ok_or_else(|| format!("Cannot register {name}"))?;
            for payload in [&mut paste, &mut backup] {
                if !payload.formats.is_empty() {
                    payload.formats.retain(|(format, _)| *format != marker);
                    payload
                        .formats
                        .insert(0, (marker, 0u32.to_le_bytes().to_vec()));
                }
            }
        }
        Ok((paste, Some(backup)))
    }

    /// Build everything before clearing. If publishing temporary text fails
    /// after the clear, put the user's snapshot back under the same lock.
    fn write_with<T>(
        &self,
        mut prepare: impl FnMut(u32, &[u8]) -> Result<T, String>,
        empty: impl FnOnce() -> Result<(), String>,
        mut publish: impl FnMut(T) -> Result<(), String>,
        rollback: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let handles = self
            .formats
            .iter()
            .map(|(format, bytes)| prepare(*format, bytes))
            .collect::<Result<Vec<_>, _>>()?;
        empty()?;
        for handle in handles {
            if let Err(error) = publish(handle) {
                return match rollback() {
                    Ok(()) => Err(error),
                    Err(reason) => Err(format!("{error}, rollback failed: {reason}")),
                };
            }
        }
        Ok(())
    }

    fn capture_with(
        listed: &[u32],
        file_contents: u32,
        mut remaining: usize,
        elapsed: impl Fn() -> Duration,
        mut read: impl FnMut(u32, usize) -> Result<Option<Vec<u8>>, String>,
    ) -> Result<Self, String> {
        // FileContents can represent multiple indexed OLE streams. A single
        // HGLOBAL cannot preserve them, even when the first file is readable.
        // Check the whole list before asking the owner to render any data.
        if listed.contains(&file_contents) {
            return Err("cannot snapshot indexed FileContents".into());
        }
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
            let Some(bytes) = bytes else {
                continue;
            };
            remaining = remaining
                .checked_sub(bytes.len())
                .ok_or_else(|| "clipboard exceeds snapshot size limit".to_string())?;
            formats.push((format, bytes));
        }
        if formats.is_empty() && !listed.is_empty() {
            return Err("clipboard contains no restorable data".into());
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
    const TEST_BUDGET: usize = 1024;
    const FILES: u32 = 15;
    const HTML: u32 = 0xc001;
    const RTF: u32 = 0xc002;
    const FILE_CONTENTS: u32 = 0xc004;

    #[test]
    fn only_a_missing_native_unicode_render_can_be_requested_again() {
        let listed = [HTML, TEXT, 16, 1, 7];
        assert!(retry_unicode_render(&listed, TEXT, 0, Duration::ZERO));
        assert!(!retry_unicode_render(&listed, TEXT, 5, Duration::ZERO));
        assert!(!retry_unicode_render(&listed, HTML, 0, Duration::ZERO));
        assert!(!retry_unicode_render(
            &listed,
            TEXT,
            0,
            SNAPSHOT_TIME_BUDGET
        ));
        for source in [1, 7] {
            assert!(!retry_unicode_render(
                &[source, TEXT],
                TEXT,
                0,
                Duration::ZERO
            ));
        }
    }

    #[test]
    fn only_a_successfully_enumerated_empty_clipboard_can_restore_as_empty() {
        let capture = |formats: &[u32]| {
            ClipboardSnapshot::capture_with(
                formats,
                FILE_CONTENTS,
                TEST_BUDGET,
                || Duration::ZERO,
                |format, _| {
                    if format == TEXT {
                        Ok(Some(vec![0, 0]))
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
    fn absent_enterprise_marker_does_not_block_text_or_mask_read_errors() {
        const MARKER: u32 = 0xc003;
        let capture = |listed: &[u32], name, error| {
            ClipboardSnapshot::capture_with(
                listed,
                FILE_CONTENTS,
                TEST_BUDGET,
                || Duration::ZERO,
                |format, _| match format {
                    MARKER => missing_format(name, error),
                    _ => Ok(Some(format.to_le_bytes().to_vec())),
                },
            )
        };
        let name = "EnterpriseDataProtectionId";
        let listed = [HTML, MARKER, TEXT];
        assert_eq!(
            capture(&listed, name, 0).unwrap().formats,
            [HTML, TEXT].map(|f| (f, f.to_le_bytes().to_vec()))
        );
        assert!(capture(&[MARKER], name, 0).is_err());
        assert!(capture(&listed, name, 5).is_err());
        assert!(capture(&listed, "Rich Text Format", 0).is_err());
    }

    #[test]
    fn indexed_files_and_unreadable_unicode_never_become_partial_snapshots() {
        let capture = |listed: &[u32]| {
            ClipboardSnapshot::capture_with(
                listed,
                FILE_CONTENTS,
                TEST_BUDGET,
                || Duration::ZERO,
                |format, _| match format {
                    HTML => Ok(Some(vec![1])),
                    TEXT => missing_format("CF_13", 0),
                    _ => panic!("must not request file contents"),
                },
            )
        };
        assert!(capture(&[HTML, TEXT]).is_err());
        assert!(capture(&[HTML, FILE_CONTENTS]).is_err());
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
            FILE_CONTENTS,
            TEST_BUDGET,
            || Duration::ZERO,
            |format, remaining| {
                assert_eq!(remaining, TEST_BUDGET - calls * 4);
                calls += 1;
                Ok(Some(format.to_le_bytes().to_vec()))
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
                FILE_CONTENTS,
                limit,
                || Duration::ZERO,
                |_, _| Ok(Some(vec![0; 2])),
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
            FILE_CONTENTS,
            TEST_BUDGET,
            || clock.get(),
            |_, _| {
                clock.set(SNAPSHOT_TIME_BUDGET + Duration::from_millis(1));
                Ok(Some(vec![0, 0]))
            },
        );
        assert!(result.is_err());
    }

    #[test]
    fn remote_paste_skips_capture_and_exclusions_and_encodes_utf16() {
        let (paste, backup) =
            ClipboardSnapshot::for_paste("字😀", true, || panic!(), |_| panic!()).unwrap();
        assert!(backup.is_none());
        assert_eq!(
            paste.formats,
            [(
                CF_UNICODETEXT,
                vec![0x57, 0x5b, 0x3d, 0xd8, 0x00, 0xde, 0, 0]
            )]
        );
    }

    #[test]
    fn local_paste_excludes_both_writes_from_history_but_preserves_empty() {
        let prepare = |formats| {
            ClipboardSnapshot::for_paste(
                "x",
                false,
                || Ok(ClipboardSnapshot { formats }),
                |name| match name {
                    "CanIncludeInClipboardHistory" => Some(101),
                    "CanUploadToCloudClipboard" => Some(102),
                    _ => None,
                },
            )
            .unwrap()
        };
        let (paste, backup) = prepare(vec![(FILES, vec![5]), (101, vec![1; 4]), (HTML, vec![6])]);
        let backup = backup.unwrap();
        for payload in [paste, backup] {
            assert_eq!(payload.formats[..2], [(102, vec![0; 4]), (101, vec![0; 4])]);
            assert_eq!(
                payload
                    .formats
                    .iter()
                    .filter(|(format, _)| *format == 101)
                    .count(),
                1
            );
        }
        assert!(prepare(vec![]).1.unwrap().formats.is_empty());
        assert!(
            ClipboardSnapshot::for_paste("x", false, || Err("busy".into()), |_| panic!()).is_err()
        );
    }

    #[test]
    fn failed_preparation_keeps_original_and_failed_publish_attempts_rollback() {
        let original = ClipboardSnapshot {
            formats: vec![(TEXT, vec![1]), (HTML, vec![2])],
        };
        let result = original.write_with(
            |id, _| {
                if id == HTML {
                    Err("allocation".into())
                } else {
                    Ok(id)
                }
            },
            || panic!(),
            |_| panic!(),
            || panic!(),
        );
        assert_eq!(result.unwrap_err(), "allocation");
        let result = original.write_with(
            |id, _| Ok(id),
            || Ok(()),
            |id| {
                if id == HTML {
                    Err("publish".into())
                } else {
                    Ok(())
                }
            },
            || Err("restore".into()),
        );
        let message = result.unwrap_err();
        assert!(message.contains("publish") && message.contains("restore"));
    }
}
