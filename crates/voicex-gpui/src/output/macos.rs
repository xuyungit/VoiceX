use super::AppHandle;
use crate::{injector, mac_modifiers::WaitSamples, trace};
use core_graphics::event::{CGEvent, CGEventTapLocation};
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

impl AppHandle {
    pub(crate) fn run_on_main_thread(
        &self,
        task: impl FnOnce() + Send + 'static,
    ) -> Result<(), String> {
        dispatch2::DispatchQueue::main().exec_async(task);
        Ok(())
    }
}

impl WaitSamples {
    pub(crate) fn report(&self, stage: &str, _: Option<uuid::Uuid>) {
        trace::mark(0, format!("modifier_blocked {stage} polls={}", self.polls));
    }
}

// The two-editor integration test uses only its own named pasteboard and PID.
// Normal dispatch uses the same AppKit and HID endpoints as the Tauri host.
pub(crate) fn pasteboard() -> Retained<NSPasteboard> {
    match TEST_EDITOR.get() {
        Some(pid) => NSPasteboard::pasteboardWithName(&NSString::from_str(&format!(
            "com.voicex.gpui-lab.test.{pid}"
        ))),
        None => NSPasteboard::generalPasteboard(),
    }
}

pub(crate) fn post_event(event: &CGEvent) {
    match TEST_EDITOR.get() {
        Some(pid) => event.post_to_pid(*pid as i32),
        None => event.post(CGEventTapLocation::HID),
    }
}
