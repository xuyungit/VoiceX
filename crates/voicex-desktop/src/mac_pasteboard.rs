//! Snapshot and restore of the macOS general pasteboard, item by item and type
//! by type.
//!
//! `arboard` covers plain text and images. Putting the user's clipboard back
//! after we borrowed it needs what it hides: every type of every item, and
//! `changeCount` to tell whether anyone wrote since. Both selection and dictation need
//! a complete snapshot before replacing the user's clipboard.

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{
    NSPasteboard, NSPasteboardContentsOptions, NSPasteboardItem, NSPasteboardWriting,
};
use objc2_foundation::{NSArray, NSData, NSString};

/// Types whose payload is not the data on the pasteboard — a promise to be
/// fulfilled later. Capturing the bytes does not capture the promise, so we
/// cannot honestly restore them.
const PROMISE_TYPE_PREFIXES: [&str; 2] = [
    "com.apple.pasteboard.promised",
    "Apple files promise pasteboard type",
];

pub(crate) fn is_promise_type(ty: &str) -> bool {
    PROMISE_TYPE_PREFIXES
        .iter()
        .any(|prefix| ty.starts_with(prefix))
}

/// Add one type's payload to the running snapshot size, refusing past
/// `max_bytes`. Saturating on purpose — an overflow that wrapped would read as
/// "plenty of room left".
pub(crate) fn accumulate_snapshot_bytes(
    total: usize,
    added: usize,
    max_bytes: usize,
) -> Result<usize, String> {
    let total = total.saturating_add(added);
    if total > max_bytes {
        return Err(format!("clipboard exceeds {max_bytes} bytes"));
    }
    Ok(total)
}

/// A captured pasteboard, item by item and type by type.
pub(crate) struct PasteboardSnapshot {
    items: Vec<Vec<(String, Vec<u8>)>>,
}

impl PasteboardSnapshot {
    /// Read every type of every item. Lazily-provided data is rendered on the
    /// spot, which is the cost of capturing it at all.
    pub(crate) fn capture(pasteboard: &NSPasteboard, max_bytes: usize) -> Result<Self, String> {
        let mut items = Vec::new();
        let mut total_bytes = 0usize;

        // AppKit returns nil on retrieval errors. Only an empty array
        // establishes that there is nothing to restore.
        let pasteboard_items = pasteboard
            .pasteboardItems()
            .ok_or("cannot enumerate pasteboard items")?;

        for item in pasteboard_items.iter() {
            let mut captured = Vec::new();
            for ty in item.types().iter() {
                let type_name = ty.to_string();
                if is_promise_type(&type_name) {
                    return Err(format!("promised type {type_name}"));
                }
                let data = item
                    .dataForType(&ty)
                    .ok_or_else(|| format!("unreadable type {type_name}"))?;

                total_bytes = accumulate_snapshot_bytes(total_bytes, data.len(), max_bytes)?;
                captured.push((type_name, data.to_vec()));
            }
            if captured.is_empty() {
                return Err("pasteboard item has no restorable types".into());
            }
            items.push(captured);
        }

        Ok(Self { items })
    }

    /// Put the captured contents back.
    ///
    /// Every item is rebuilt *before* the pasteboard is cleared: clearing is
    /// the destructive step, so anything that can fail must fail while the
    /// user's clipboard is still intact. Clearing first and then hitting a
    /// failure mid-rebuild would leave them with an empty or half-restored
    /// clipboard.
    ///
    /// `current_host_only` keeps the write off Universal Clipboard: a restore
    /// is not something the user copied, so it should not reach their other
    /// devices.
    pub(crate) fn restore_if_unchanged(
        &self,
        pasteboard: &NSPasteboard,
        expected: isize,
        current_host_only: bool,
    ) -> Result<bool, String> {
        if pasteboard.changeCount() != expected {
            return Ok(false);
        }
        let mut rebuilt: Vec<Retained<NSPasteboardItem>> = Vec::with_capacity(self.items.len());
        for types in &self.items {
            let item = NSPasteboardItem::new();
            for (type_name, bytes) in types {
                let ns_type = NSString::from_str(type_name);
                let ns_data = NSData::with_bytes(bytes);
                if !item.setData_forType(&ns_data, &ns_type) {
                    return Err(format!("setData failed for {type_name}"));
                }
            }
            rebuilt.push(item);
        }

        write_if_unchanged(pasteboard, expected, &rebuilt, current_host_only)
            .map(|revision| revision.is_some())
    }
}

/// Publish prepared items, or skip if another copy has taken ownership.
/// AppKit cannot atomically compare and clear. Keep allocation and conversion
/// outside the window between the final check and the destructive operation.
pub(crate) fn write_if_unchanged(
    pasteboard: &NSPasteboard,
    expected: isize,
    items: &[Retained<NSPasteboardItem>],
    current_host_only: bool,
) -> Result<Option<isize>, String> {
    let writable: Vec<&ProtocolObject<dyn NSPasteboardWriting>> = items
        .iter()
        .map(|item| ProtocolObject::from_ref(&**item))
        .collect();
    let objects = NSArray::from_slice(&writable);
    if pasteboard.changeCount() != expected {
        return Ok(None);
    }
    let revision = if current_host_only {
        pasteboard.prepareForNewContentsWithOptions(NSPasteboardContentsOptions::CurrentHostOnly)
    } else {
        pasteboard.clearContents()
    };
    if pasteboard.changeCount() != revision {
        return Ok(None);
    }
    if !items.is_empty() && !pasteboard.writeObjects(&objects) {
        return Err("writeObjects returned false".to_string());
    }
    Ok((pasteboard.changeCount() == revision).then_some(revision))
}

#[cfg(all(test, feature = "integration-tests"))]
pub(crate) fn with_test_pasteboard(test: fn(&NSPasteboard)) {
    // AppKit can crash while updating its type cache during concurrent reads,
    // even when each test uses a separately named pasteboard.
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap();
    objc2::rc::autoreleasepool(|_| {
        let board = NSPasteboard::pasteboardWithUniqueName();
        test(&board);
        board.clearContents();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUDGET: usize = 32 * 1024 * 1024;

    #[cfg(feature = "integration-tests")]
    #[test]
    fn promised_files_prevent_a_partial_text_only_backup() {
        with_test_pasteboard(|board| {
            let item = NSPasteboardItem::new();
            let promise = NSString::from_str("com.apple.pasteboard.promised-file-url");
            let original = NSString::from_str("original");
            let text = unsafe { objc2_app_kit::NSPasteboardTypeString };
            assert!(item.setString_forType(&original, text));
            assert!(item.setString_forType(&original, &promise));
            let written = write_if_unchanged(board, board.changeCount(), &[item], false)
                .unwrap()
                .unwrap();
            let error = PasteboardSnapshot::capture(board, BUDGET).err().unwrap();
            assert!(error.contains("promised type"));
            assert_eq!(board.changeCount(), written);
            assert_eq!(board.stringForType(text).unwrap(), original);
            assert_eq!(board.stringForType(&promise).unwrap(), original);
        });
    }

    #[cfg(feature = "integration-tests")]
    #[test]
    fn empty_and_multi_item_snapshots_round_trip_in_order() {
        with_test_pasteboard(|board| {
            board.clearContents();
            let empty = PasteboardSnapshot::capture(board, BUDGET).unwrap();
            let items = ["first", "second"].map(|text| {
                let item = NSPasteboardItem::new();
                assert!(item.setString_forType(&NSString::from_str(text), unsafe {
                    objc2_app_kit::NSPasteboardTypeString
                }));
                item
            });
            let written = write_if_unchanged(board, board.changeCount(), &items, false)
                .unwrap()
                .unwrap();
            let original = PasteboardSnapshot::capture(board, BUDGET).unwrap();
            assert_eq!(original.items.len(), 2);
            assert!(empty.restore_if_unchanged(board, written, true).unwrap());
            assert!(
                PasteboardSnapshot::capture(board, BUDGET)
                    .unwrap()
                    .items
                    .is_empty()
            );
            assert!(
                original
                    .restore_if_unchanged(board, board.changeCount(), false)
                    .unwrap()
            );
            let restored = PasteboardSnapshot::capture(board, BUDGET).unwrap();
            assert_eq!(restored.items, original.items);
        });
    }

    #[test]
    fn promise_types_are_recognised() {
        assert!(is_promise_type("com.apple.pasteboard.promised-file-url"));
        assert!(is_promise_type(
            "com.apple.pasteboard.promised-file-content-type"
        ));
        assert!(is_promise_type("Apple files promise pasteboard type"));
        assert!(!is_promise_type("public.utf8-plain-text"));
        assert!(!is_promise_type("public.png"));
    }

    #[test]
    fn the_snapshot_budget_refuses_rather_than_holding_a_huge_clipboard() {
        assert_eq!(accumulate_snapshot_bytes(0, 1024, BUDGET).unwrap(), 1024);
        assert_eq!(
            accumulate_snapshot_bytes(BUDGET - 1, 1, BUDGET).unwrap(),
            BUDGET,
            "exactly at the budget still fits"
        );
        assert!(accumulate_snapshot_bytes(BUDGET, 1, BUDGET).is_err());
    }

    #[test]
    fn the_budget_is_a_running_total_across_types_not_a_per_type_limit() {
        // One item can carry the same content in a dozen flavours; each under
        // the cap while the whole is far over it.
        let half = BUDGET / 2;
        let after_first = accumulate_snapshot_bytes(0, half, BUDGET).unwrap();
        assert!(accumulate_snapshot_bytes(after_first, half + 1, BUDGET).is_err());
    }

    #[test]
    fn an_overflowing_total_refuses_instead_of_wrapping_to_roomy() {
        assert!(accumulate_snapshot_bytes(usize::MAX, usize::MAX, BUDGET).is_err());
    }
}
