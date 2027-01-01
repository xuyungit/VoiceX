use super::*;
use crate::connection_check::{Failure, Issue, Request, Scope, Snapshot, State};
use gpui_kit::{
    AnyWindowHandle, Task, TestSupportExt,
    component::{WindowExt, notification::Notification},
};
use std::collections::BTreeMap;
use voicex_core::settings::services::Capability;

#[derive(Default)]
pub(in crate::shell) struct Checks {
    entries: BTreeMap<Scope, Entry>,
    writer: Option<crossbeam_channel::Sender<crate::dictation::Job>>,
    pub(super) check_after_save: Option<(String, AnyWindowHandle)>,
}

#[derive(Default)]
struct Entry {
    pending: Option<Task<()>>,
    state: State,
}

fn scope(a: &Account) -> Scope {
    (a.id.clone(), a.revision)
}

// Capability colors have no bearing on authorization or the selected service.
fn tag_style(c: Capability, cx: &App) -> (IconName, gpui_kit::Hsla) {
    let (icon, light, dark) = match c {
        Capability::Asr => (IconName::Mic, 0x255e98, 0x94c9ff),
        Capability::Llm => (IconName::Sparkles, 0x6947a4, 0xc6abff),
        Capability::Tts => (IconName::Volume2, 0x126c61, 0x79daca),
    };
    (
        icon,
        rgb(if cx.theme().is_dark() { dark } else { light }).into(),
    )
}

impl Checks {
    pub(super) fn tags(&self, a: &Account, cx: &App) -> Div {
        let entry = self.entries.get(&scope(a));
        line()
            .justify_start()
            .gap_1p5()
            .flex_wrap()
            .children(a.capabilities().into_iter().map(|c| {
                let denied = entry.is_some_and(|e| e.state.denied.contains(&c));
                let (icon, ink) = tag_style(c, cx);
                let ink = if denied { cx.theme().warning } else { ink };
                line()
                    .flex_shrink_0()
                    .gap_1()
                    .h(px(22.))
                    .px_2()
                    .rounded(px(6.))
                    .bg(ink.opacity(if cx.theme().is_dark() { 0.13 } else { 0.09 }))
                    .text_color(ink)
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(Icon::new(icon).with_size(px(13.)))
                    .child(c.label())
                    .when(denied, |tag| tag.child(tr("调用未获授权")))
            }))
    }

    fn save(&self) {
        let Some(writer) = &self.writer else { return };
        let snapshot = Snapshot(
            self.entries
                .iter()
                .filter(|(_, e)| e.state != State::default())
                .map(|((id, rev), e)| (id.clone(), (*rev, e.state.clone())))
                .collect(),
        );
        let _ = writer.send(crate::dictation::Job::SaveChecks(snapshot));
    }
    pub(in crate::shell) fn retain_current(&mut self, p: &Services) {
        let before = self.entries.len();
        self.entries.retain(|(id, rev), _| {
            p.get(id)
                .is_some_and(|a| a.complete() && a.revision == *rev)
        });
        if before != self.entries.len() {
            self.save();
        }
    }
    pub(super) fn start(
        &mut self,
        key: Scope,
        window: AnyWindowHandle,
        bus: &Bus,
        cx: &mut Context<Shell>,
    ) {
        let entry = self.entries.entry(key.clone()).or_default();
        if entry.pending.is_some() {
            return;
        }
        let (reply, rx) = tokio::sync::oneshot::channel();
        let _ = bus.try_send(Event::Inputs(Action::CheckConnection(Request {
            scope: key.clone(),
            reply,
        })));
        entry.pending = Some(cx.spawn(async move |shell, cx| {
            let result = rx.await.unwrap_or(Err(Failure::Unconfirmed));
            let _ = shell.update(cx, |s, cx| {
                let Some(settings) = &s.inputs.settings else {
                    return;
                };
                let Some(a) = settings
                    .services
                    .get(&key.0)
                    .filter(|a| a.revision == key.1)
                else {
                    return;
                };
                let Some(e) = s.services.checks.entries.get_mut(&key) else {
                    return;
                };
                e.pending = None;
                // Keep the last definitive result on network or list permission errors.
                // Show the outcome of this attempt, never a cached green toast.
                if result.is_ok() || result == Err(Failure::Authentication) {
                    e.state.denied.clear();
                    e.state.result = Some(result);
                } else if !matches!(e.state.result, Some(Ok(()) | Err(Failure::Authentication))) {
                    e.state.result = Some(result);
                }
                s.services.checks.save();
                let name = label(a, &settings.services);
                let note = match result {
                    Err(reason) => {
                        let message = format!("{name} · {}", reason.message());
                        if reason == Failure::Authentication {
                            Notification::error(message)
                        } else {
                            Notification::warning(message)
                        }
                    }
                    Ok(()) => Notification::success(format!("{name} · {}", tr("验证通过"))),
                };
                cx.defer(move |cx| {
                    let _ = window.update(cx, |_, w, cx| w.push_notification(note, cx));
                });
                cx.notify();
            });
        }));
    }
    pub(in crate::shell) fn tested(&mut self, key: &Scope, service: impl Into<Option<Capability>>) {
        let e = self.entries.entry(key.clone()).or_default();
        e.pending = None;
        let recovered = service.into().is_some_and(|c| e.state.denied.remove(&c));
        if recovered || e.state.result != Some(Ok(())) {
            e.state.result = Some(Ok(()));
            self.save();
        }
    }
    pub(in crate::shell) fn auth_failed(&self, a: &Account) -> bool {
        self.entries
            .get(&scope(a))
            .is_some_and(|entry| entry.state.result == Some(Err(Failure::Authentication)))
    }
    pub(super) fn status(&self, a: &Account, cx: &App) -> Div {
        let e = self.entries.get(&scope(a));
        let theme = cx.theme();
        let (color, text) = if e.is_some_and(|e| e.pending.is_some()) {
            (theme.primary, tr("验证中…"))
        } else if let Some(Err(err)) = e.and_then(|e| e.state.result) {
            (
                if err == Failure::Authentication {
                    theme.danger
                } else {
                    theme.warning
                },
                err.message(),
            )
        } else if e.is_some_and(|e| e.state.result == Some(Ok(()))) {
            (theme.success, tr("上次验证通过"))
        } else {
            (theme.muted_foreground.opacity(0.55), tr("连接尚未验证"))
        };
        line()
            .justify_start()
            .gap_1p5()
            .text_size(px(11.))
            .text_color(theme.muted_foreground)
            .child(
                div()
                    .id(format!("check-status-{}", a.id))
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(11.))
                    .h(px(19.))
                    .role(gpui_kit::Role::Status)
                    .aria_label(text)
                    .test_support()
                    .child(div().size(px(7.)).rounded_full().bg(color))
                    .tooltip(move |w, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(text).build(w, cx)
                    }),
            )
            .child(text)
    }
    pub(super) fn check_button(&self, a: &Account, locked: bool, cx: &Context<Shell>) -> Button {
        let key = scope(a);
        let loading = self.entries.get(&key).is_some_and(|e| e.pending.is_some());
        let label = if loading {
            tr("验证中…")
        } else {
            tr("验证连接")
        };
        Button::new(format!("verify-{}", a.id))
            .ghost()
            .small()
            .icon(IconName::RefreshCw)
            .tooltip(label)
            .accessibility_label(label)
            .loading(loading)
            .disabled(locked || loading || !a.complete())
            .on_click(cx.listener(move |s, _, w, cx| {
                s.services
                    .checks
                    .start(key.clone(), w.window_handle(), &s.bus, cx);
                cx.notify();
            }))
    }
}

impl Shell {
    pub(crate) fn restore_checks(
        &mut self,
        snapshot: Snapshot,
        writer: Option<crossbeam_channel::Sender<crate::dictation::Job>>,
    ) {
        let checks = &mut self.services.checks;
        checks.writer = writer;
        for (id, (revision, state)) in snapshot.0 {
            checks.entries.insert(
                (id, revision),
                Entry {
                    state,
                    pending: None,
                },
            );
        }
    }

    pub(crate) fn connection_issue(&mut self, key: Scope, issue: Issue) {
        if !self
            .inputs
            .settings
            .as_ref()
            .and_then(|s| s.services.get(&key.0))
            .is_some_and(|a| a.complete() && a.revision == key.1)
        {
            return;
        }
        let checks = &mut self.services.checks;
        let e = checks.entries.entry(key).or_default();
        e.pending = None;
        match issue {
            Issue::InvalidCredentials => {
                if e.state.result == Some(Err(Failure::Authentication)) {
                    return;
                }
                e.state.result = Some(Err(Failure::Authentication));
                e.state.denied.clear();
            }
            Issue::Denied(service) => {
                if !e.state.denied.insert(service) {
                    return;
                }
            }
        }
        checks.save();
    }
}
