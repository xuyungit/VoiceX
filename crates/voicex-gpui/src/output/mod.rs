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
        let (options, _) =
            InjectionOptions::for_app(app.as_ref(), settings.mode, &settings.overrides);
        let resolved = app.map(|app| ResolvedApp {
            process_id: app.process_id,
            target_app: app.to_target_app_identity(),
            app_name: app.display_name.or(app.process_name),
            remote_bridge: options.clipboard_bridge,
        });
        (options.injector(), resolved)
    });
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inputs::Edit;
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
