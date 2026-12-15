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
pub(crate) use macos::install;

pub(crate) use voicex_desktop::input_host::MainThread;

use crate::post_edit::{coordinator, diagnostics::Reason};

pub(crate) fn injection_stage(epoch: u64, name: &'static str) {
    // Keep the queue, target lookup, clipboard bridge and native dispatch
    // boundaries in the daily log. Internal scheduling is in the full trace.
    match name {
        "worker" | "lock" | "prepare" | "typing" => {
            crate::trace::detail(epoch, format_args!("input_stage {name}"))
        }
        _ => crate::trace::mark(epoch, format_args!("input_stage {name}")),
    }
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
    deliver_with(epoch, row, cancel, settings, || {
        detect_foreground_app(&MainThread::Native)
    })
}

fn deliver_with(
    epoch: u64,
    row: &mut HistoryRecord,
    cancel: Cancel,
    settings: &Settings,
    foreground: impl FnOnce() -> Result<crate::foreground_app::ForegroundAppInfo, String>,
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
    let attempt = coordinator::begin_attempt();
    let mut pending = None;
    let receipt = injector::inject_serialized_with_receipt(&row.text, guard, identity, || {
        // Resolve inside the original lock after the original modifier checks.
        let app = match foreground() {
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
        pending = prepare_observation(attempt, &row.mode, options.clipboard_bridge, app.as_ref());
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
            .as_ref()
            .and_then(|app| app.target_app.clone())
            .filter(|app| !app.is_self)
    {
        row.target_app_platform = Some(app.platform);
        row.target_app_key = Some(app.app_key);
        row.target_app_name = Some(app.app_name);
    }
    if pending.is_some() {
        coordinator::finish_dispatch(attempt, receipt, row.text.clone(), pending);
    } else if outcome != InjectionOutcome::Dispatched {
        coordinator::skipped(attempt, Reason::DispatchFailed);
    }
    outcome
}

fn prepare_observation(
    attempt: u64,
    mode: &str,
    remote: bool,
    app: Option<&crate::foreground_app::ForegroundAppInfo>,
) -> Option<coordinator::Pending> {
    let reason = if !mode.starts_with("assistant") {
        Reason::ModeExcluded
    } else if remote {
        Reason::RemoteTargetUnsupported
    } else if let Some(app) = app.filter(|a| !a.is_self) {
        return coordinator::prepare(attempt, app.process_id);
    } else {
        Reason::TargetUnavailable
    };
    coordinator::skipped(attempt, reason);
    None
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

#[cfg(test)]
mod observation_tests {
    use super::*;
    use crate::post_edit::diagnostics::{self, Status};

    #[test]
    fn translations_and_remote_sessions_never_start_a_native_read() {
        let _guard = diagnostics::TEST_LOCK.lock().unwrap();
        diagnostics::set_enabled(true);
        for (mode, remote, expected) in [
            ("translate_en_hands_free", false, Reason::ModeExcluded),
            (
                "assistant_push_to_talk",
                true,
                Reason::RemoteTargetUnsupported,
            ),
            ("assistant_push_to_talk", false, Reason::TargetUnavailable),
        ] {
            assert!(
                prepare_observation(coordinator::begin_attempt(), mode, remote, None).is_none()
            );
            let s = diagnostics::snapshot();
            assert_eq!((s.status, s.reason), (Status::Skipped, expected));
        }
        diagnostics::set_enabled(false);
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "Run separately with the synthetic AppKit session-fixture. Requires Accessibility."]
    fn appkit_edit_reaches_lab_history() {
        use crate::{
            foreground_app::ForegroundAppInfo,
            post_edit::{
                platform::{ObserverWorker, ReadError},
                records,
            },
            storage,
        };
        use base64::Engine;
        use std::{
            io::{BufRead, BufReader, Write},
            process::{Command, Stdio},
            time::{Duration, Instant},
        };
        let root = tempfile::tempdir().unwrap();
        let db = voicex_core::storage::Database::open(root.path()).unwrap();
        let (tx, _rx) = async_channel::unbounded();
        storage::attach(root.path(), &tx).unwrap();
        crate::post_edit_host::init(&tx).unwrap();
        records::set_mode(records::Mode::Records).unwrap();
        let mut fixture =
            Command::new(std::env::var_os("VOICEX_POST_EDIT_SESSION_FIXTURE").unwrap())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
        let pid = fixture.id();
        let mut replies = BufReader::new(fixture.stdout.take().unwrap()).lines();
        assert_eq!(replies.next().unwrap().unwrap(), "ready");
        let mut input = fixture.stdin.take().unwrap();
        let mut send = |cmd: &str| {
            writeln!(input, "{cmd}").unwrap();
            assert_eq!(replies.next().unwrap().unwrap(), "ok");
        };
        send("set\tplain\t\t0");
        let reader = ObserverWorker::start().unwrap();
        assert!(
            reader
                .capture(0, pid, Duration::from_secs(2))
                .unwrap()
                .text
                .is_empty()
        );
        assert_eq!(crate::foreground_app::frontmost_pid(), Some(pid));
        install(Some(pid));
        let mut row = HistoryRecord::translated_reading(
            "synthetic".into(),
            "支座返力".into(),
            "fixture".into(),
        );
        row.mode = "assistant_push_to_talk".into();
        let settings = Settings {
            mode: TextInjectionMode::Typing,
            overrides: vec![],
        };
        let outcome = deliver_with(1, &mut row, Cancel::default(), &settings, || {
            Ok(ForegroundAppInfo {
                platform: "macos".into(),
                process_id: pid,
                display_name: Some("AppKit fixture".into()),
                process_name: Some("fixture".into()),
                bundle_id: Some("local.fixture".into()),
                app_user_model_id: None,
                executable_path: None,
                is_self: false,
            })
        });
        assert_eq!(outcome, InjectionOutcome::Dispatched);
        db.persist_record(row.clone()).unwrap();
        let wait = |predicate: &dyn Fn(&diagnostics::Snapshot) -> bool| {
            let end = Instant::now() + Duration::from_secs(6);
            loop {
                let s = diagnostics::snapshot();
                if predicate(&s) {
                    return s;
                }
                assert!(Instant::now() < end, "{s:?}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        wait(&|s| s.status == Status::Observing);
        send(&format!(
            "edit\t{}",
            base64::engine::general_purpose::STANDARD.encode("支座反力")
        ));
        let first = wait(&|s| s.substitutions == Some(1));
        let stable_ms = first.last_observed_ms.unwrap_or(0)
            + crate::post_edit::observation::STABLE_FOR.as_millis() as u64;
        wait(&|s| s.substitutions == Some(1) && s.last_observed_ms.is_some_and(|t| t >= stable_ms));
        // The synthetic editor deliberately retains focus. Do not depend on
        // a native blur notification, another recording or a 60s timeout.
        let switched = Instant::now();
        coordinator::host_activated();
        wait(&|s| s.reason == Reason::FocusLeft);
        let end = Instant::now() + Duration::from_secs(3);
        while records::list(1, 0).unwrap().records.is_empty() {
            assert!(Instant::now() < end, "missing observed edit");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(switched.elapsed() < Duration::from_secs(3));
        let saved = db.history_record(&row.id).unwrap();
        assert_eq!(saved.edited_text.as_deref(), Some("支座反力"));
        assert_eq!(saved.text, "支座返力");
        send("secure");
        let secure = ObserverWorker::start()
            .unwrap()
            .capture(0, pid, Duration::from_secs(1));
        assert!(matches!(secure, Err(ReadError::SecureInput)));
        writeln!(input, "quit").unwrap();
        assert!(fixture.wait().unwrap().success());
    }
}
