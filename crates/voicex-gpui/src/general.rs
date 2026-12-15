//! General settings reflect OS state, never a cached database preference.
use crate::{
    Event, Lab,
    autostart::{self, AutostartState},
    permissions::{self, PermissionKind, PermissionState, PermissionsSnapshot},
    shell::Page,
};
use gpui_kit::App;
use std::time::{Duration, Instant};

const GRACE: Duration = Duration::from_secs(4);
const POLL_MS: u64 = 1500;

pub fn rows(p: &PermissionsSnapshot) -> [(PermissionKind, PermissionState); 3] {
    use PermissionKind::*;
    [
        (Microphone, p.microphone),
        (Accessibility, p.accessibility),
        (InputMonitoring, p.input_monitoring),
    ]
}

pub fn missing(state: PermissionState) -> bool {
    matches!(
        state,
        PermissionState::NotDetermined | PermissionState::Denied
    )
}

#[derive(Default)]
pub struct Panel {
    pub permissions: Option<PermissionsSnapshot>,
    pub startup: Option<Result<AutostartState, String>>,
    pub busy: bool,
    checking: bool,
    check_again: bool,
    pub poll_pending: bool,
    down_since: Option<Instant>,
    pub restart: bool,
}

impl Panel {
    pub fn attention(&self) -> bool {
        self.restart
            || self
                .permissions
                .as_ref()
                .is_some_and(|p| rows(p).iter().any(|(_, state)| missing(*state)))
    }

    // Keep retrying a failed installation during the grace period. A tap that is
    // still installed but disabled must not be installed twice.
    pub fn observe(&mut self, snapshot: PermissionsSnapshot, now: Instant) -> bool {
        let ready = !missing(snapshot.accessibility) && !missing(snapshot.input_monitoring);
        let down = ready && !snapshot.hotkey_listener_active;
        if !down {
            self.down_since = None;
        }
        let expired = down && now.duration_since(*self.down_since.get_or_insert(now)) >= GRACE;
        self.restart = expired && !missing(snapshot.microphone);
        self.permissions = Some(snapshot);
        down && !expired
    }
}

pub enum Action {
    Refresh,
    Startup(bool),
    Permission(PermissionKind),
    Loaded(Result<AutostartState, String>),
    Check,
    Poll,
    Checked(PermissionsSnapshot),
    #[cfg(target_os = "macos")]
    GuideOpened(
        u64,
        Result<gpui_kit::WindowHandle<crate::permission_guide::Guide>, String>,
    ),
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
        None => autostart::status(crate::AUTOSTART_VALUE_NAME),
        Some(enabled) => autostart::set_enabled(crate::AUTOSTART_VALUE_NAME, enabled),
    }
}

impl Lab {
    pub fn general_action(&mut self, action: Action, cx: &mut App) {
        if self.testing || !self.auto_hotkeys {
            return;
        }
        let shell = self.shell.read(cx);
        let general = shell.inputs.page == Page::General;
        let change = match action {
            Action::Refresh => {
                self.check_permissions(cx);
                if !general || self.shell.read(cx).general.busy {
                    return;
                }
                None
            }
            Action::Startup(enabled) => {
                if !general
                    || shell.general.busy
                    || !matches!(shell.general.startup, Some(Ok(state)) if can_change(state))
                {
                    return;
                }
                Some(enabled)
            }
            Action::Loaded(startup) => {
                self.shell.update(cx, |s, cx| {
                    s.general.startup = Some(startup);
                    s.general.busy = false;
                    cx.notify();
                });
                return;
            }
            Action::Permission(kind) => {
                if !matches!(shell.inputs.page, Page::General | Page::Overview) {
                    return;
                }
                if kind == PermissionKind::Microphone
                    && permissions::state(kind) == PermissionState::NotDetermined
                {
                    if let Err(err) = permissions::request_microphone() {
                        self.status(err, cx);
                    }
                } else if let Some(url) = permissions::settings_url(kind) {
                    #[cfg(target_os = "macos")]
                    if kind != PermissionKind::Microphone {
                        self.open_guide(kind, cx);
                    }
                    cx.open_url(url);
                }
                self.check_permissions(cx);
                return;
            }
            Action::Check => return self.check_permissions(cx),
            Action::Poll => {
                self.shell.update(cx, |s, _| s.general.poll_pending = false);
                return self.check_permissions(cx);
            }
            Action::Checked(mut snapshot) => {
                snapshot.hotkey_listener_active = self.hook_installed && self.hotkey.enabled();
                let have_settings = shell.inputs.settings.is_some();
                let retry = self.shell.update(cx, |s, cx| {
                    s.general.checking = false;
                    let changed = s.general.permissions.as_ref().map(rows) != Some(rows(&snapshot));
                    let restart = s.general.restart;
                    let retry = s.general.observe(snapshot, Instant::now());
                    if changed || s.general.restart != restart {
                        cx.notify();
                    }
                    retry
                });
                if retry && have_settings && !self.hook_installed {
                    self.ensure_hook(cx);
                }
                if self
                    .shell
                    .update(cx, |s, _| std::mem::take(&mut s.general.check_again))
                {
                    return self.check_permissions(cx);
                }
                let panel = &self.shell.read(cx).general;
                if (retry || (panel.attention() && !panel.restart)) && !panel.poll_pending {
                    self.shell.update(cx, |s, _| s.general.poll_pending = true);
                    self.later(POLL_MS, Event::General(Action::Poll), cx);
                }
                return;
            }
            #[cfg(target_os = "macos")]
            Action::GuideOpened(request, result) => {
                if request != self.guide_request {
                    if let Ok(handle) = result {
                        let _ = handle.update(cx, |_, w, _| w.remove_window());
                    }
                    return;
                }
                match result {
                    Ok(handle) => self.guide = Some(handle),
                    Err(e) => {
                        self.status(
                            tr_format!(
                                "无法打开权限引导 · {e}",
                                "Could not show permission guide · {e}"
                            ),
                            cx,
                        );
                        let _ = self.bus.try_send(Event::Show);
                    }
                }
                return;
            }
        };
        self.shell.update(cx, |s, cx| {
            s.general.busy = true;
            cx.notify();
        });
        let tx = self.bus.clone();
        std::thread::spawn(move || {
            let _ = tx.try_send(Event::General(Action::Loaded(startup(change))));
        });
    }

    fn check_permissions(&self, cx: &mut App) {
        if self.shell.read(cx).general.checking {
            self.shell.update(cx, |s, _| s.general.check_again = true);
            return;
        }
        self.shell.update(cx, |s, _| s.general.checking = true);
        let tx = self.bus.clone();
        cx.background_executor()
            .spawn(async move {
                let _ = tx.try_send(Event::General(Action::Checked(permissions::snapshot(
                    false,
                ))));
            })
            .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grant_starts_a_grace_period_and_recovery_clears_the_prompt() {
        use PermissionState::*;
        let mut p = Panel::default();
        let mut snapshot = PermissionsSnapshot {
            platform: "macos",
            microphone: Granted,
            accessibility: Denied,
            input_monitoring: Granted,
            hotkey_listener_active: false,
        };
        let now = Instant::now();
        assert!(!p.observe(snapshot.clone(), now));
        assert!(p.attention() && !p.restart);
        snapshot.accessibility = Granted;
        let granted = now + GRACE;
        assert!(p.observe(snapshot.clone(), granted));
        assert!(!p.restart);
        assert!(!p.observe(snapshot.clone(), granted + GRACE));
        assert!(p.restart);
        snapshot.hotkey_listener_active = true;
        assert!(!p.observe(snapshot, granted + GRACE));
        assert!(!p.attention());
    }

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
