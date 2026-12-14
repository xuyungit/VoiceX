//! Host bindings for the same foreground lookup, injector and receipts as Tauri.
use crate::{
    foreground_app::{TextInjectionAppOverride, detect_foreground_app},
    injector::{
        self, AttemptIdentity, InjectionGuard, InjectionOptions, InjectionOutcome, ResolvedApp,
        TextInjectionMode,
    },
};
use uuid::Uuid;
use voicex_core::{local_asr::Cancel, settings::AppSettings, storage::HistoryRecord};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::{install, pasteboard, post_event};

mod handle;
pub(crate) use handle::AppHandle;

// The Lab has no post-edit observer to invalidate.
pub(crate) fn dispatch_boundary() {}

pub(crate) fn injection_stage(epoch: u64, name: &'static str) {
    crate::trace::mark(epoch, format_args!("input_stage {name}"));
}

pub struct Settings {
    mode: TextInjectionMode,
    overrides: Vec<TextInjectionAppOverride>,
}

impl From<&AppSettings> for Settings {
    fn from(settings: &AppSettings) -> Self {
        let mode = TextInjectionMode::from_str(&settings.text_injection_mode);
        let overrides: Vec<_> = settings
            .text_injection_overrides
            .iter()
            .cloned()
            .map(|item| TextInjectionAppOverride {
                platform: item.platform,
                app_name: item.app_name,
                match_kind: item.match_kind,
                match_value: item.match_value,
                mode: item.mode,
                skip_clipboard_restore: item.skip_clipboard_restore,
            })
            .collect();

        Self { mode, overrides }
    }
}

pub fn deliver(
    epoch: u64,
    row: &mut HistoryRecord,
    cancel: Cancel,
    settings: &Settings,
) -> InjectionOutcome {
    let Ok(record_id) = Uuid::parse_str(&row.id) else {
        crate::trace::mark(epoch, "input_result invalid_record");
        return InjectionOutcome::Failed;
    };
    let identity = AttemptIdentity {
        session_id: Uuid::new_v4(),
        record_id,
        injection_epoch: epoch,
    };
    let guard = InjectionGuard::new(move || cancel.is_cancelled());
    let receipt = injector::inject_serialized_with_receipt(&row.text, guard, identity, || {
        // Resolve inside the original lock after the original modifier checks.
        let app = match detect_foreground_app(&AppHandle) {
            Ok(app) => Some(app),
            Err(_) => {
                crate::trace::mark(epoch, "foreground_unavailable");
                None
            }
        };
        if let Some(app) = &app {
            crate::app_icons::record_foreground_app_async(app);
        }
        let options = settings.options(app.as_ref());
        crate::trace::mark(
            epoch,
            format_args!(
                "input_policy mode={:?} bridge={} retain={} roundtrip={}",
                options.mode,
                options.clipboard_bridge,
                options.skip_clipboard_restore,
                cfg!(target_os = "macos") && options.focus_roundtrip_pid.is_some()
            ),
        );
        let resolved = app.map(|app| ResolvedApp {
            process_id: app.process_id,
            target_app: app.to_target_app_identity(),
            app_name: app.display_name.or(app.process_name),
            remote_bridge: options.clipboard_bridge,
        });
        (options.injector(), resolved)
    });
    // These are the OS call boundaries from the shared receipt, not the time
    // the destination displayed the text. Native cleanup can finish later.
    if let Some(at) = receipt.dispatch_started_at {
        crate::trace::at(at, epoch, "input_native_start");
    }
    if let Some(at) = receipt.dispatch_finished_at {
        crate::trace::at(at, epoch, "input_native_end");
    }
    let code = match &receipt.outcome {
        injector::DispatchOutcome::CommandsPosted => "posted",
        injector::DispatchOutcome::CancelledBeforeDispatch => "cancelled",
        injector::DispatchOutcome::PartialOrUncertain => "uncertain",
        injector::DispatchOutcome::Failed { code } => code,
    };
    crate::trace::mark(epoch, format_args!("input_result {code}"));
    crate::trace::mark(
        epoch,
        format!(
            "input_target {:?}",
            receipt.resolved_app.as_ref().map(|app| app.process_id)
        ),
    );
    let outcome = InjectionOutcome::from(&receipt.outcome);
    if outcome == InjectionOutcome::Dispatched
        && let Some(app) = receipt
            .resolved_app
            .and_then(|app| app.target_app)
            .filter(|app| !app.is_self)
    {
        row.target_app_platform = Some(app.platform);
        row.target_app_key = Some(app.app_key);
        row.target_app_name = Some(app.app_name);
    }
    outcome
}

impl Settings {
    fn options(&self, app: Option<&crate::foreground_app::ForegroundAppInfo>) -> InjectionOptions {
        let (options, _) = InjectionOptions::for_app(app, self.mode, &self.overrides);
        // Windows App refreshes the redirected clipboard on reactivation.
        // Request that independently of an explicit "keep clipboard" rule.
        #[cfg(target_os = "macos")]
        if let Some(target) =
            app.filter(|a| !a.is_self && (a.is_macos_rdp() || macos::test_bridge(a.process_id)))
        {
            return InjectionOptions {
                clipboard_bridge: true,
                focus_roundtrip_pid: Some(target.process_id),
                ..options
            };
        }
        options
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inputs::Edit;
    #[cfg(target_os = "macos")]
    #[test]
    fn windows_app_reactivates_without_disabling_restore_for_the_user() {
        let mut app = crate::foreground_app::ForegroundAppInfo {
            platform: "macOS".into(),
            bundle_id: Some("com.microsoft.rdc.macos".into()),
            display_name: None,
            process_name: None,
            executable_path: None,
            app_user_model_id: None,
            process_id: 42,
            is_self: false,
        };
        let mut settings = Settings::from(&AppSettings::default());
        let remote = settings.options(Some(&app));
        assert_eq!(remote.focus_roundtrip_pid, Some(42));
        assert!(remote.clipboard_bridge && !remote.skip_clipboard_restore);
        settings.overrides.push(TextInjectionAppOverride {
            platform: "macos".into(),
            app_name: "Windows App".into(),
            match_kind: "bundle_id".into(),
            match_value: "com.microsoft.rdc.macos".into(),
            mode: "pasteboard".into(),
            skip_clipboard_restore: true,
        });
        assert!(settings.options(Some(&app)).skip_clipboard_restore);
        app.bundle_id = Some("example.editor".into());
        assert_eq!(settings.options(Some(&app)).focus_roundtrip_pid, None);
        assert_eq!(settings.options(None).focus_roundtrip_pid, None);
    }

    #[test]
    fn per_app_mode_round_trip_only_changes_the_matching_target() {
        use crate::foreground_app::ForegroundAppInfo;
        use voicex_core::settings::TextInjectionAppOverride as Rule;
        let mut prefs = AppSettings::default();
        let app = ForegroundAppInfo {
            platform: "Windows".into(),
            display_name: Some("Editor".into()),
            process_name: Some("editor.exe".into()),
            executable_path: None,
            bundle_id: None,
            app_user_model_id: None,
            is_self: false,
            process_id: 1,
        };
        let mut rule = Rule {
            platform: "windows".into(),
            app_name: "Editor".into(),
            match_kind: "process_name".into(),
            match_value: "EDITOR.EXE".into(),
            mode: "typing".into(),
            skip_clipboard_restore: true,
        };
        let root = tempfile::tempdir().unwrap();
        let db = voicex_core::storage::Database::open(root.path()).unwrap();
        Edit::Injection(TextInjectionMode::Pasteboard)
            .apply(&mut prefs)
            .unwrap();
        for mode in ["typing", "pasteboard", ""] {
            rule.mode = mode.into();
            Edit::Override(rule.clone()).apply(&mut prefs).unwrap();
            db.save_settings(&prefs).unwrap();
            prefs = db.get_settings().unwrap();
            let settings = Settings::from(&prefs);
            let options = settings.options(Some(&app));
            assert_eq!(options.mode == TextInjectionMode::Typing, mode == "typing");
            assert_eq!(settings.options(None).mode, TextInjectionMode::Pasteboard);
            assert_eq!(
                prefs.text_injection_overrides.len(),
                usize::from(!mode.is_empty())
            );
            if mode != "typing" {
                assert_eq!(options.skip_clipboard_restore, mode == "pasteboard");
            }
        }
    }

    #[test]
    fn next_delivery_uses_the_saved_mode_without_restarting() {
        let mut prefs = AppSettings::default();
        for mode in [TextInjectionMode::Typing, TextInjectionMode::Pasteboard] {
            Edit::Injection(mode).apply(&mut prefs).unwrap();
            let settings = Settings::from(&prefs);
            let (options, _) = InjectionOptions::for_app(None, settings.mode, &settings.overrides);
            assert_eq!(options.mode, mode);
        }
    }
}
