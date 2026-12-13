pub(crate) use crate::injector::InjectionOptions;
use crate::injector::{
    inject_serialized_with_receipt, AttemptIdentity, InjectionGuard, InjectionReceipt, ResolvedApp,
    TextInjector,
};
use tauri::async_runtime;

/// Handles text injection off the main async tasks to avoid blocking.
#[derive(Clone, Default)]
pub struct TextInjectionService;

impl TextInjectionService {
    pub fn new() -> Self {
        Self
    }

    /// Inject text in a blocking thread with a cancellation guard.
    /// Returns a JoinHandle so callers can await completion.
    ///
    /// Resolve the current destination inside the injection lock, after
    /// waiting for physical modifiers, instead of using the recording's app.
    pub fn inject_background_guarded(
        &self,
        text: String,
        guard: InjectionGuard,
        identity: AttemptIdentity,
        resolve: impl FnOnce() -> (TextInjector, Option<ResolvedApp>) + Send + 'static,
    ) -> Option<tauri::async_runtime::JoinHandle<InjectionReceipt>> {
        if text.is_empty() {
            return None;
        }

        Some(async_runtime::spawn_blocking(move || {
            inject_serialized_with_receipt(&text, guard, identity, resolve)
        }))
    }
}
