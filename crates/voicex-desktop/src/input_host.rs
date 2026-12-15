//! Host dispatch for the foreground query, spoken selection and injection.
#[cfg(target_os = "macos")]
pub type Dispatch =
    std::sync::Arc<dyn Fn(Box<dyn FnOnce() + Send>) -> Result<(), String> + Send + Sync>;

#[derive(Clone)]
pub enum MainThread {
    Native,
    #[cfg(target_os = "macos")]
    Host(Dispatch),
}
#[cfg(target_os = "macos")]
impl MainThread {
    pub(crate) fn run_on_main_thread(
        &self,
        task: impl FnOnce() + Send + 'static,
    ) -> Result<(), String> {
        match self {
            Self::Host(dispatch) => dispatch(Box::new(task)),
            Self::Native => native::schedule(Box::new(task)),
        }
    }
}

// Native termination can stop pumping AppKit immediately. Drop queued
// closures (and their reply senders) before waiting for the workers.
#[cfg(target_os = "macos")]
mod native {
    use std::sync::{Arc, Mutex, Weak};
    type Task = Box<dyn FnOnce() + Send>;
    type Pending = Mutex<Option<Task>>;
    static QUEUE: Mutex<Option<Vec<Weak<Pending>>>> = Mutex::new(Some(Vec::new()));

    pub(super) fn schedule(task: Task) -> Result<(), String> {
        let pending = Arc::new(Mutex::new(Some(task)));
        {
            let mut guard = QUEUE.lock().unwrap();
            let queue = guard.as_mut().ok_or("Application is quitting")?;
            queue.retain(|item| item.strong_count() != 0);
            queue.push(Arc::downgrade(&pending));
        }
        dispatch2::DispatchQueue::main().exec_async(move || {
            let task = pending.lock().unwrap().take();
            if let Some(run) = task {
                run();
            }
        });
        Ok(())
    }

    pub fn cancel_native_dispatch() {
        let pending = QUEUE.lock().unwrap().take().unwrap_or_default();
        for item in pending.into_iter().filter_map(|entry| entry.upgrade()) {
            let task = item.lock().unwrap().take();
            drop(task);
        }
    }
}
#[cfg(target_os = "macos")]
pub use native::cancel_native_dispatch;

pub(crate) use crate::post_edit::coordinator::dispatch_boundary;
use std::sync::OnceLock;
pub static INJECTION_STAGE: OnceLock<fn(u64, &'static str)> = OnceLock::new();
pub(crate) fn injection_stage(epoch: u64, stage: &'static str) {
    if let Some(mark) = INJECTION_STAGE.get() {
        mark(epoch, stage)
    } else {
        log::trace!("injection epoch={epoch} stage={stage}");
    }
}
#[cfg(target_os = "macos")]
mod mac {
    use core_graphics::event::CGEvent;
    use objc2::rc::Retained;
    use objc2_app_kit::NSPasteboard;
    use std::sync::OnceLock;
    pub struct InputTarget {
        pub pasteboard: fn() -> Retained<NSPasteboard>,
        pub post_event: fn(&CGEvent),
    }
    pub static TARGET: OnceLock<InputTarget> = OnceLock::new();
    pub(crate) fn pasteboard() -> Retained<NSPasteboard> {
        match TARGET.get() {
            Some(target) => (target.pasteboard)(),
            None => NSPasteboard::generalPasteboard(),
        }
    }
    pub(crate) fn post_event(event: &CGEvent) {
        match TARGET.get() {
            Some(target) => (target.post_event)(event),
            None => event.post(core_graphics::event::CGEventTapLocation::HID),
        }
    }
}
#[cfg(target_os = "macos")]
pub use mac::*;
