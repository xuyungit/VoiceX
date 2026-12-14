use super::inputs::{group, help, label, line, panel, row_base};
use super::*;
use crate::i18n::tr;
use crate::{
    autostart::{self, AutostartState},
    general::{Action, can_change},
    permissions::{PermissionKind, PermissionState},
};

fn detail(cx: &App, text: impl Into<gpui_kit::SharedString>) -> Div {
    div()
        .text_size(px(11.))
        .line_height(px(16.))
        .text_color(cx.theme().foreground.opacity(0.48))
        .child(text.into())
}

impl Shell {
    fn startup_section(&self, cx: &App) -> Div {
        use AutostartState::*;
        let startup = self.general.startup.as_ref();
        let state = startup.and_then(|r| r.as_ref().ok()).copied();
        let sender = self.bus.clone();
        let toggle = Switch::new("startup")
            .accessibility_label(tr("登录时自动启动"))
            .checked(state == Some(Enabled))
            .disabled(self.general.busy || !state.is_some_and(can_change))
            .on_change(move |on, _, _| {
                let _ = sender.try_send(Event::General(Action::Startup(*on)));
            });
        let mut panel = panel(cx).child(
            row_base(cx, false)
                .child(label(
                    cx,
                    tr("登录时自动启动"),
                    tr("登录系统后在后台启动 VoiceX Lab，不打开主窗口。"),
                ))
                .child(toggle),
        );
        let message = match startup {
            Some(Ok(RequiresApproval)) => tr("请在“登录项与扩展”中允许 VoiceX Lab。").to_owned(),
            Some(Ok(DisabledInSystem)) => {
                tr("已在 Windows“启动应用”中关闭。在这里打开会重新启用。").into()
            }
            Some(Ok(Unsupported)) => tr("需要在 macOS 13 或更高版本中运行 VoiceX Lab.app。").into(),
            Some(Err(e)) => tr_format!(
                "无法设置登录启动，请重新读取。{e}",
                "Could not set launch at login. Refresh and retry. {e}"
            ),
            _ => String::new(),
        };
        if !message.is_empty() {
            panel = panel.child(
                line()
                    .pb(px(8.))
                    .child(detail(cx, message))
                    .when(state == Some(RequiresApproval), |d| {
                        d.when_some(autostart::settings_url(), |d, url| {
                            d.child(
                                Button::new("login-items")
                                    .small()
                                    .label(tr("登录项设置"))
                                    .on_click(move |_, _, cx| cx.open_url(url)),
                            )
                        })
                    })
                    .when(matches!(startup, Some(Err(_))), |d| {
                        d.child(self.button("refresh-startup", tr("重试"), || {
                            Event::General(Action::Refresh)
                        }))
                    }),
            );
        }
        group(tr("启动"), panel)
    }

    pub(super) fn general(&self, cx: &App) -> Div {
        use PermissionKind::*;
        use PermissionState::*;
        let mut permissions = panel(cx);
        if let Some(p) = &self.general.permissions {
            for (kind, name, description, state) in [
                (
                    Microphone,
                    tr("麦克风"),
                    tr("录制你的语音用于识别。"),
                    p.microphone,
                ),
                (
                    Accessibility,
                    tr("辅助功能"),
                    tr("让快捷键生效，并把文字输入到其他应用。"),
                    p.accessibility,
                ),
                (
                    InputMonitoring,
                    tr("输入监控"),
                    tr("在其他应用中也能识别 VoiceX 的快捷键。"),
                    p.input_monitoring,
                ),
            ] {
                let (status, action) = match state {
                    Granted => (tr("已开启"), None),
                    Denied => (
                        tr("未开启"),
                        Some(if kind == Microphone {
                            tr("打开设置")
                        } else {
                            tr("去授权")
                        }),
                    ),
                    NotDetermined => (tr("尚未询问"), Some(tr("允许"))),
                    NotApplicable => continue,
                };
                let info = div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .line_height(px(19.))
                    .child(name)
                    .child(detail(cx, format!("{description} · {status}")));
                permissions = permissions.child(
                    row_base(cx, kind != Microphone)
                        .min_h(px(53.))
                        .child(info)
                        .when_some(action, |d, action| {
                            d.child(
                                self.button(name, action, move || {
                                    Event::General(Action::Permission(kind))
                                })
                                .disabled(self.general.busy),
                            )
                        }),
                );
            }
        } else {
            permissions =
                permissions.child(row_base(cx, false).child(detail(cx, tr("正在读取权限…"))));
        }
        div().flex().flex_col().gap(px(24.))
            .child(self.startup_section(cx))
            .child(div().flex().flex_col().gap(px(6.)).child(
                div().flex().items_center().gap(px(6.)).px(px(2.))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(tr("系统权限")))
                    .child(help(cx, tr("系统权限"), tr("这里显示系统当前的授权状态。在系统设置中做的更改会在回到 VoiceX 时更新。")))
            ).child(permissions))
    }
}
