use super::AppHandle;
use crate::{injector, mac_modifiers::WaitSamples, trace};
use core_graphics::event::CGEvent;
use objc2::rc::Retained;
use objc2_app_kit::NSPasteboard;
use objc2_foundation::NSString;
use std::sync::OnceLock;

static TEST_EDITOR: OnceLock<u32> = OnceLock::new();

pub(crate) fn install(editor: Option<u32>) {
    if let Some(pid) = editor {
        TEST_EDITOR.set(pid).expect("duplicate input test");
    }
    assert!(injector::MAIN_THREAD_APP.set(AppHandle).is_ok());
}

// Only the process-scoped test editor with its own pasteboard can opt in.
pub(super) fn test_bridge(pid: u32) -> bool {
    TEST_EDITOR.get() == Some(&pid) && std::env::var_os("LAB_TEST_RDP").is_some()
}

impl WaitSamples {
    pub(crate) fn report(&self, stage: &str, _: Option<uuid::Uuid>) {
        trace::mark(0, format!("modifier_blocked {stage} polls={}", self.polls));
    }
}

// The two-editor integration test uses only its own named pasteboard and PID.
// Normal dispatch uses the same AppKit and HID endpoints as the Tauri host.
#[cfg(not(test))]
pub(crate) fn pasteboard() -> Retained<NSPasteboard> {
    match TEST_EDITOR.get() {
        Some(pid) => NSPasteboard::pasteboardWithName(&NSString::from_str(&format!(
            "com.voicex.gpui-lab.test.{pid}"
        ))),
        None => NSPasteboard::generalPasteboard(),
    }
}

#[cfg(not(test))]
pub(crate) fn post_event(event: &CGEvent) {
    use core_graphics::event::CGEventTapLocation;
    match TEST_EDITOR.get() {
        Some(pid) => event.post_to_pid(*pid as i32),
        None => event.post(CGEventTapLocation::HID),
    }
}

// The Rust test binary cannot use the general pasteboard or global HID.
// The delayed restore runs on a different thread and needs the same board.
#[cfg(test)]
pub(crate) fn pasteboard() -> Retained<NSPasteboard> {
    static NAME: OnceLock<String> = OnceLock::new();
    let name = NAME.get_or_init(|| format!("com.voicex.gpui-lab.test.{}", uuid::Uuid::new_v4()));
    NSPasteboard::pasteboardWithName(&NSString::from_str(name))
}

#[cfg(test)]
pub(crate) fn post_event(event: &CGEvent) {
    // Only the isolated AppKit integration test registers its own child.
    event.post_to_pid(TEST_EDITOR.get().copied().unwrap_or_else(std::process::id) as i32);
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_app_kit::NSPasteboardTypeString;

    #[test]
    #[ignore = "Run alone. Uses a private AppKit pasteboard and posts only to this test PID."]
    fn consecutive_pastes_restore_the_original_copy_on_shutdown() {
        objc2::rc::autoreleasepool(|_| {
            let board = pasteboard();
            let ty = unsafe { NSPasteboardTypeString };
            board.clearContents();
            assert!(board.setString_forType(&NSString::from_str("original"), ty));
            let injector = injector::TextInjector::new();
            for value in ["first", "second"] {
                injector.inject(value).unwrap();
                assert_eq!(board.stringForType(ty).unwrap().to_string(), value);
            }
            injector::TextInjector::finish_pending_restore();
            assert_eq!(board.stringForType(ty).unwrap().to_string(), "original");
            board.clearContents();
        });
    }
}
