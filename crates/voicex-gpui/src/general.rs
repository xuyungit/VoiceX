//! General settings reflect OS state, never a cached database preference.
use crate::{
    Event, Lab,
    autostart::{self, AutostartState},
    permissions::{self, PermissionKind, PermissionState, PermissionsSnapshot},
    shell::Page,
};
use gpui_kit::App;

#[derive(Default)]
pub struct Panel {
    pub permissions: Option<PermissionsSnapshot>,
    pub startup: Option<Result<AutostartState, String>>,
    pub busy: bool,
}

pub enum Action {
    Refresh,
    Startup(bool),
    Permission(PermissionKind),
    Loaded(PermissionsSnapshot, Result<AutostartState, String>),
}

pub fn can_change(state: AutostartState) -> bool {
    matches!(
        state,
        AutostartState::Enabled | AutostartState::Disabled | AutostartState::DisabledInSystem
    )
}

fn startup(change: Option<bool>) -> Result<AutostartState, String> {
    // SMAppService acts on the main bundle. A loose cargo binary has no Lab identity.
    #[cfg(target_os = "macos")]
    if objc2_foundation::NSBundle::mainBundle()
        .bundleIdentifier()
        .as_deref()
        != Some(&*objc2_foundation::NSString::from_str(
            "com.voicex.gpui-lab",
        ))
    {
        return Ok(AutostartState::Unsupported);
    }
    match change {
        None => autostart::status(),
        Some(enabled) => autostart::set_enabled(enabled),
    }
}

impl Lab {
    pub fn general_action(&self, action: Action, cx: &mut App) {
        if let Action::Loaded(snapshot, startup) = action {
            self.shell.update(cx, |s, cx| {
                s.general = Panel {
                    permissions: Some(snapshot),
                    startup: Some(startup),
                    busy: false,
                };
                cx.notify();
            });
            return;
        }
        let shell = self.shell.read(cx);
        if shell.inputs.page != Page::General || shell.general.busy || self.testing {
            return;
        }
        let change = match action {
            Action::Refresh => None,
            Action::Startup(enabled) => {
                if !matches!(shell.general.startup, Some(Ok(state)) if can_change(state)) {
                    return;
                }
                Some(enabled)
            }
            Action::Permission(kind) => {
                if kind == PermissionKind::Microphone
                    && permissions::state(kind) == PermissionState::NotDetermined
                {
                    if let Err(err) = permissions::request_microphone() {
                        self.status(err, cx);
                    }
                } else if let Some(url) = permissions::settings_url(kind) {
                    cx.open_url(url);
                }
                return;
            }
            Action::Loaded(..) => unreachable!(),
        };
        self.shell.update(cx, |s, cx| {
            s.general.busy = true;
            cx.notify();
        });
        let tx = self.bus.clone();
        let installed = self.hook_installed;
        std::thread::spawn(move || {
            let state = startup(change);
            let _ = tx.try_send(Event::General(Action::Loaded(
                permissions::snapshot(installed),
                state,
            )));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn login_item_waits_for_os_approval() {
        use AutostartState::*;
        assert!(can_change(Enabled) && can_change(Disabled) && can_change(DisabledInSystem));
        assert!(!can_change(RequiresApproval) && !can_change(Unsupported));
    }

    #[cfg(windows)]
    #[test]
    fn lab_has_its_own_login_entry() {
        assert_eq!(crate::AUTOSTART_VALUE_NAME, "VoiceX Lab");
    }
}
