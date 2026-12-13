//! Shell-specific operations used by the shared desktop injector.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) use crate::post_edit::coordinator::dispatch_boundary;
pub(crate) use tauri::AppHandle;

#[cfg(target_os = "macos")]
pub(crate) fn pasteboard() -> objc2::rc::Retained<objc2_app_kit::NSPasteboard> {
    objc2_app_kit::NSPasteboard::generalPasteboard()
}

#[cfg(target_os = "macos")]
pub(crate) fn post_event(event: &core_graphics::event::CGEvent) {
    event.post(core_graphics::event::CGEventTapLocation::HID);
}
