use super::*;
use crate::{
    audio::device::SYSTEM_DEFAULT_UID,
    hotkey,
    inputs::{Action, Edit, Shortcut},
};
use gpui_kit::component::input::{Input, InputState};

pub(super) fn group(label: &'static str, body: Div) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .flex_shrink_0()
        .child(
            div()
                .px(px(2.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(label),
        )
        .child(body)
}

pub(super) fn panel(cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .px(px(16.))
        .rounded(px(10.))
        .bg(cx.theme().group_box)
}

pub(super) fn row(cx: &App, label: &'static str, divider: bool) -> Div {
    line()
        .min_h(px(42.))
        .py(px(6.))
        .gap(px(24.))
        .when(divider, |d| {
            d.border_t_1().border_color(cx.theme().sidebar_border)
        })
        .child(div().flex_shrink_0().child(label))
}

pub(super) fn section(cx: &App) -> gpui_kit::Div {
    div()
        .flex()
        .flex_col()
        .p_4()
        .gap_3()
        .rounded(px(10.))
        .flex_shrink_0()
        .bg(cx.theme().group_box)
}

pub(super) fn line() -> gpui_kit::Div {
    div().flex().items_center().justify_between().gap_2()
}

pub(super) fn hint(cx: &App, text: impl Into<gpui_kit::SharedString>) -> gpui_kit::Div {
    div()
        .text_size(px(12.))
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

impl Shell {
    pub(super) fn edit(
        &self,
        id: impl Into<gpui_kit::ElementId>,
        label: impl Into<gpui_kit::SharedString>,
        edit: Edit,
    ) -> Button {
        let tx = self.bus.clone();
        Button::new(id)
            .label(label.into())
            .on_click(move |_, _, _| {
                let _ = tx.try_send(Event::Inputs(Action::Save(edit.clone())));
            })
    }

    pub(super) fn hotkey_section(&self, locked: bool, cx: &App) -> Div {
        let pane = &self.inputs;
        let prefs = pane.settings.as_ref().unwrap();
        let capturing = matches!(pane.capture, Some((_, Shortcut::Dictation)));
        let label = if capturing {
            "请按下热键…".into()
        } else {
            pane.label()
        };
        let capture = self
            .button(
                "capture",
                if capturing { "取消" } else { "录制" },
                || Event::Inputs(Action::Capture(Shortcut::Dictation)),
            )
            .disabled(locked && !capturing);
        let custom = prefs.binding != hotkey::default_binding();
        let controls = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .flex_wrap()
            .justify_end()
            .child(
                div()
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .bg(cx.theme().muted)
                    .child(label),
            )
            .child(capture)
            .when(custom, |d| {
                d.child(
                    self.edit(
                        "reset-key",
                        "恢复默认",
                        Edit::Hotkey(Shortcut::Dictation, None),
                    )
                    .ghost()
                    .disabled(locked),
                )
            });
        let on = prefs.timing.trigger == crate::gesture::TranslationTriggerMode::DoubleTap;
        let active = prefs.timing.translation && on;
        let timing = prefs.timing;
        let window = timing.window_ms;
        let ms = timing.hold_ms as u32;
        let legend = div()
            .flex()
            .gap(px(8.))
            .child(super::overview::pill(cx, "单击", "免按说话", false))
            .child(super::overview::pill(cx, "长按", "按住说话", false))
            .when(active, |d| {
                d.child(super::overview::pill(cx, "双击", "翻译", false))
            });
        let reset_hold = self.button("reset-hold", "恢复默认", || {
            Event::Inputs(Action::Save(Edit::Hold(
                voicex_core::settings::AppSettings::default().hold_threshold_ms,
            )))
        });
        let reset_window = self.button("reset-window", "恢复默认", || {
            Event::Inputs(Action::Save(Edit::Window(
                voicex_core::settings::AppSettings::default().double_tap_window_ms,
            )))
        });
        let adjust = |value, down: Button, up: Button, reset: Button, disabled| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(down)
                .child(div().w(px(76.)).text_center().child(format!("{value} ms")))
                .child(up)
                .child(reset.ghost().disabled(disabled))
        };
        let blocked = locked || !active;
        let double = adjust(
            window,
            self.edit("faster", "−", Edit::Window(window.saturating_sub(10)))
                .disabled(blocked || window <= 250),
            self.edit("slower", "+", Edit::Window(window.saturating_add(10)))
                .disabled(blocked || window >= 700),
            reset_window,
            blocked,
        );
        let hold = adjust(
            ms,
            self.edit("shorter", "−", Edit::Hold(ms.saturating_sub(100).max(100)))
                .disabled(locked || ms <= 100),
            self.edit("longer", "+", Edit::Hold(ms.saturating_add(100)))
                .disabled(locked),
            reset_hold,
            locked,
        );
        let trigger = self
            .edit(
                "double-tap",
                if on { "双击热键" } else { "已关闭" },
                Edit::DoubleTap(!on),
            )
            .disabled(locked || !timing.translation);
        let body = panel(cx)
            .child(row(cx, "录音热键", false).child(controls))
            .child(
                row(cx, "翻译触发方式", true).child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .when(!timing.translation, |d| {
                            d.child(hint(cx, "请先在 LLM 设置中开启翻译模式"))
                        })
                        .when(active && !prefs.polish.configured(), |d| {
                            d.child(hint(cx, "请先配置模型和密钥"))
                        })
                        .child(trigger),
                ),
            )
            .child(row(cx, "双击时间窗口", true).child(double))
            .child(row(cx, "长按阈值", true).child(hold));
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                line()
                    .px(px(2.))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("热键"))
                    .child(legend),
            )
            .child(body)
    }

    pub(super) fn microphone_section(&self, locked: bool, cx: &App) -> gpui_kit::Div {
        let p = &self.inputs;
        let selected = p
            .settings
            .as_ref()
            .and_then(|s| s.device.as_deref())
            .unwrap_or(SYSTEM_DEFAULT_UID);
        let meter = p.meter.as_ref().map(|level| level.read().0.activity);
        let testing = meter.is_some();
        let devices = p.devices.as_deref().unwrap_or_default();
        let missing = selected != SYSTEM_DEFAULT_UID && !devices.iter().any(|d| d.uid == selected);
        let options = devices
            .iter()
            .map(|device| {
                let name = if device.is_default {
                    "跟随系统".into()
                } else {
                    device.name.replace(" (Current Default)", "（默认）")
                };
                (device.uid.clone(), name, device.uid == selected)
            })
            .collect::<Vec<_>>();
        let name = options
            .iter()
            .find(|(_, _, active)| *active)
            .map(|(_, name, _)| name.as_str())
            .unwrap_or("选择输入设备")
            .to_owned();
        let tx = self.bus.clone();
        let picker = Button::new("device-picker")
            .disabled(locked || devices.len() <= 1)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .w(px(264.))
                    .child(div().flex_1().truncate().child(name))
                    .child("⌄"),
            )
            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |mut menu, _, _| {
                for (uid, name, selected) in &options {
                    let tx = tx.clone();
                    let uid = uid.clone();
                    menu = menu.item(
                        PopupMenuItem::new(name.clone())
                            .checked(*selected)
                            .on_click(move |_, _, _| {
                                let _ = tx.try_send(Event::Inputs(Action::Save(Edit::Device(
                                    uid.clone(),
                                ))));
                            }),
                    );
                }
                menu.scrollable(true).max_h(px(280.)).min_w(px(280.))
            });
        let levels = div()
            .flex()
            .flex_1()
            .gap(px(3.))
            .items_center()
            .children((0..36).map(|i| {
                let active = meter.unwrap_or(0.) * 36. > i as f32;
                div().flex_1().h(px(12.)).rounded_sm().bg(if active {
                    cx.theme().success
                } else {
                    cx.theme().border
                })
            }));
        let test = self
            .button(
                "test-input",
                if testing {
                    "停止测试"
                } else {
                    "测试电平"
                },
                || Event::Inputs(Action::Test),
            )
            .disabled(!testing && (locked || p.settings.is_none() || devices.len() <= 1));
        let refresh = self
            .button("refresh", "刷新设备", || Event::Inputs(Action::Refresh))
            .ghost()
            .disabled(locked || p.devices.is_none());
        let body = panel(cx)
            .child(
                row(cx, "输入设备", false).child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(picker)
                        .child(refresh),
                ),
            )
            .when(p.devices.is_none(), |d| {
                d.child(hint(cx, "正在获取输入设备…"))
            })
            .when(p.devices.is_some() && devices.len() <= 1, |d| {
                d.child(hint(cx, "未检测到麦克风，请连接设备后刷新。"))
            })
            .when(devices.len() > 1 && missing, |d| {
                d.child(hint(
                    cx,
                    "指定设备当前不可用，将按原版规则使用系统默认设备。",
                ))
            })
            .child(row(cx, "音量电平", true).child(levels).child(test));
        group("录音", body)
    }

    pub(super) fn recognition_section(
        &mut self,
        locked: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let Some(prefs) = self.inputs.settings.as_ref().map(|p| p.asr) else {
            return section(cx).child(hint(cx, "正在读取识别设置"));
        };
        let key = self
            .asr_key
            .get_or_insert_with(|| {
                cx.new(|cx| {
                    InputState::new(w, cx)
                        .masked(true)
                        .placeholder(if prefs.has_key {
                            "已保存 · 留空沿用"
                        } else {
                            "百炼北京地域 API Key"
                        })
                })
            })
            .clone();
        let save = Button::new("start-qwen-asr")
            .label(if prefs.online {
                "更新识别 Key"
            } else {
                "保存并启用千问实时"
            })
            .primary()
            .disabled(locked)
            .on_click(cx.listener(|s, _, _, cx| {
                if let Some(input) = &s.asr_key {
                    let key = input.read(cx).value().to_string();
                    let _ = s
                        .bus
                        .try_send(Event::Inputs(Action::Save(Edit::Asr(Some(key)))));
                }
            }));
        let active = if prefs.online {
            "千问实时"
        } else {
            "本地批处理"
        };
        let current =
            panel(cx)
                .child(row(cx, "识别服务", false).child(
                    div().flex().items_center().gap(px(12.)).child(active).when(
                        prefs.online,
                        |d| {
                            d.child(
                                self.edit("asr-local", "切回本地批处理", Edit::Asr(None))
                                    .disabled(locked),
                            )
                        },
                    ),
                ))
                .child(row(cx, "模型", true).child(hint(
                    cx,
                    if prefs.online {
                        crate::asr::MODEL
                    } else {
                        local_asr::model_label()
                    },
                )));
        let online = panel(cx)
            .child(
                row(cx, "API Key", false)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&key).mask_toggle().disabled(locked)),
                    )
                    .child(save),
            )
            .child(
                hint(
                    cx,
                    format!(
                        "{} · 启用后，麦克风音频会实时发送至阿里云百炼（北京）。",
                        crate::asr::MODEL
                    ),
                )
                .pb(px(12.)),
            );
        div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(group("服务提供方", current))
            .child(group("千问语音识别配置", online))
    }
}
