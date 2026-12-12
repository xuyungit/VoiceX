use tauri::async_runtime;

use crate::foreground_app::{
    is_clipboard_bridge_target, match_text_injection_override, ForegroundAppInfo,
    TextInjectionAppOverride,
};
use crate::injector::{
    inject_serialized_with_receipt, AttemptIdentity, InjectionGuard, InjectionReceipt, ResolvedApp,
    TextInjectionMode, TextInjector,
};

pub(crate) struct InjectionOptions {
    pub(crate) mode: TextInjectionMode,
    pub(crate) clipboard_bridge: bool,
    skip_clipboard_restore: bool,
    focus_roundtrip_pid: Option<u32>,
}

impl InjectionOptions {
    /// The caller decides when to capture the foreground app. Only dictation
    /// can proceed with an unknown destination.
    pub(crate) fn for_app<'a>(
        app: Option<&ForegroundAppInfo>,
        default_mode: TextInjectionMode,
        overrides: &'a [TextInjectionAppOverride],
    ) -> (Self, Option<&'a str>) {
        let matched = app.and_then(|app| match_text_injection_override(app, overrides));
        let mode = matched.map_or(default_mode, |item| TextInjectionMode::from_str(&item.mode));
        // Remote or unknown destinations need a longer paste delay. Only an
        // explicit override keeps the clipboard and requests a focus round-trip.
        let skip_clipboard_restore = matched.is_some_and(|item| item.skip_clipboard_restore);
        let clipboard_bridge =
            app.is_none_or(|app| is_clipboard_bridge_target(app, skip_clipboard_restore));
        let focus_roundtrip_pid = app
            .filter(|app| skip_clipboard_restore && !app.is_self)
            .map(|app| app.process_id);
        let options = Self {
            mode,
            clipboard_bridge,
            skip_clipboard_restore,
            focus_roundtrip_pid,
        };
        (options, matched.map(|item| item.app_name.as_str()))
    }

    pub(crate) fn injector(self) -> TextInjector {
        TextInjector::with_mode(self.mode, self.skip_clipboard_restore)
            .with_clipboard_bridge(self.clipboard_bridge)
            .with_focus_roundtrip_target(self.focus_roundtrip_pid)
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use TextInjectionMode::{Pasteboard, Typing};

    #[test]
    fn remote_delay_and_clipboard_retention_are_independent() {
        let mut app = ForegroundAppInfo {
            platform: "Windows".into(),
            display_name: None,
            process_name: Some("mstsc.exe".into()),
            bundle_id: None,
            app_user_model_id: None,
            executable_path: None,
            process_id: 123,
            is_self: false,
        };
        let (remote, _) = InjectionOptions::for_app(Some(&app), Typing, &[]);
        assert_eq!(remote.mode, Typing);
        assert!(remote.clipboard_bridge && !remote.skip_clipboard_restore);
        assert_eq!(remote.focus_roundtrip_pid, None);

        app.process_name = Some("editor.exe".into());
        let mut rules = [TextInjectionAppOverride {
            platform: "Windows".into(),
            app_name: "Editor".into(),
            match_kind: "process_name".into(),
            match_value: "editor.exe".into(),
            mode: "pasteboard".into(),
            skip_clipboard_restore: false,
        }];
        let (normal, matched) = InjectionOptions::for_app(Some(&app), Typing, &rules);
        assert_eq!(matched, Some("Editor"));
        assert_eq!(normal.mode, Pasteboard);
        assert!(!normal.clipboard_bridge && !normal.skip_clipboard_restore);
        rules[0].skip_clipboard_restore = true;
        let (explicit, _) = InjectionOptions::for_app(Some(&app), Typing, &rules);
        assert!(explicit.clipboard_bridge && explicit.skip_clipboard_restore);
        assert_eq!(explicit.focus_roundtrip_pid, Some(123));
        app.is_self = true;
        let (own, _) = InjectionOptions::for_app(Some(&app), Typing, &rules);
        assert_eq!(own.focus_roundtrip_pid, None);
        let (unknown, matched) = InjectionOptions::for_app(None, Typing, &rules);
        assert_eq!(matched, None);
        assert_eq!(unknown.mode, Typing);
        assert!(unknown.clipboard_bridge && !unknown.skip_clipboard_restore);
        assert_eq!(unknown.focus_roundtrip_pid, None);
    }
}
