use super::*;
use crate::{
    audio::device::SYSTEM_DEFAULT_UID,
    hotkey,
    inputs::{Action, Edit, Shortcut},
};
use gpui_kit::component::input::{Input, InputState};

pub(super) fn section() -> gpui_kit::Div {
    div()
        .flex()
        .flex_col()
        .p_4()
        .gap_3()
        .rounded_xl()
        .border_1()
        .border_color(rgb(0x303e53))
        .bg(rgb(0x202835))
}

pub(super) fn line() -> gpui_kit::Div {
    div().flex().items_center().justify_between().gap_2()
}

pub(super) fn hint(text: impl Into<gpui_kit::SharedString>) -> gpui_kit::Div {
    div().text_xs().text_color(rgb(0xa5b4cd)).child(text.into())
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

    fn hotkey_section(&self, locked: bool) -> gpui_kit::Div {
        let pane = &self.inputs;
        let prefs = pane.settings.as_ref();
        let capturing = matches!(pane.capture, Some((_, Shortcut::Dictation)));
        let label = if capturing {
            "请按下热键…".into()
        } else {
            pane.label()
        };
        let controls = div()
            .flex()
            .gap_2()
            .items_center()
            .child(
                div()
                    .text_sm()
                    .bg(rgb(0x151e2c))
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .text_color(rgb(0x9bcaff))
                    .child(label),
            )
            .child(
                self.button(
                    "capture",
                    if capturing { "取消" } else { "录制热键" },
                    || Event::Inputs(Action::Capture(Shortcut::Dictation)),
                )
                .disabled(locked && !capturing),
            )
            .child(
                self.edit(
                    "reset-key",
                    "恢复 F8",
                    Edit::Hotkey(Shortcut::Dictation, None),
                )
                .ghost()
                .disabled(locked || prefs.is_some_and(|s| s.binding == hotkey::default_binding())),
            );
        section()
            .flex_shrink_0()
            .child(
                line()
                    .child(
                        div()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child("听写热键"),
                    )
                    .child(controls),
            )
            .child(hint(
                "点按开始，再按结束。长按后松手结束。与正式版同时使用时，请选不同的热键。",
            ))
            .when_some(prefs, |section, prefs| {
                let ms = prefs.timing.hold_ms as u32;
                let controls = div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(
                        self.edit("shorter", "−", Edit::Hold(ms.saturating_sub(100).max(100)))
                            .disabled(locked || ms <= 100),
                    )
                    .child(
                        div()
                            .w(px(90.))
                            .text_center()
                            .text_sm()
                            .child(format!("{ms} ms")),
                    )
                    .child(
                        self.edit("longer", "+", Edit::Hold(ms.saturating_add(100)))
                            .disabled(locked),
                    )
                    .child(
                        self.button("reset-hold", "恢复默认", || {
                            let ms =
                                voicex_core::settings::AppSettings::default().hold_threshold_ms;
                            Event::Inputs(Action::Save(Edit::Hold(ms)))
                        })
                        .ghost()
                        .disabled(locked),
                    );
                let active =
                    prefs.timing.trigger == crate::gesture::TranslationTriggerMode::DoubleTap;
                let window = prefs.timing.window_ms;
                let disabled = locked || !prefs.timing.translation;
                let trigger = self
                    .edit(
                        "double-tap",
                        if active { "双击热键" } else { "已关闭" },
                        Edit::DoubleTap(!active),
                    )
                    .disabled(disabled)
                    .map(|b| {
                        if active && !disabled {
                            b.primary()
                        } else {
                            b.secondary()
                        }
                    });
                section
                    .child(
                        line()
                            .child(div().text_sm().child("长按阈值"))
                            .child(controls),
                    )
                    .child(
                        line().child(div().text_sm().child("英文翻译")).child(
                            div()
                                .flex()
                                .gap_2()
                                .items_center()
                                .when(!prefs.timing.translation, |d| {
                                    d.child(hint("请先在「润色与翻译」中启用翻译"))
                                })
                                .when(
                                    prefs.timing.translation && !prefs.polish.configured(),
                                    |d| d.child(hint("请先配置模型和密钥")),
                                )
                                .child(trigger),
                        ),
                    )
                    .when(active && prefs.timing.translation, |d| {
                        d.child(
                            line().child(div().text_sm().child("双击间隔")).child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        self.edit(
                                            "faster",
                                            "−",
                                            Edit::Window(window.saturating_sub(10)),
                                        )
                                        .disabled(locked || window <= 250),
                                    )
                                    .child(
                                        div()
                                            .w(px(90.))
                                            .text_center()
                                            .text_sm()
                                            .child(format!("{window} ms")),
                                    )
                                    .child(
                                        self.edit(
                                            "slower",
                                            "+",
                                            Edit::Window(window.saturating_add(10)),
                                        )
                                        .disabled(locked || window >= 700),
                                    )
                                    .child(
                                        self.button("reset-window", "恢复默认", || {
                                            Event::Inputs(Action::Save(Edit::Window(
                                                voicex_core::settings::AppSettings::default()
                                                    .double_tap_window_ms,
                                            )))
                                        })
                                        .ghost()
                                        .disabled(locked),
                                    ),
                            ),
                        )
                        .child(hint(
                            "双击进入英文翻译，录音不中断。再按一次结束并输入译文。",
                        ))
                    })
            })
    }

    fn microphone_section(&self, locked: bool) -> gpui_kit::Div {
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
        let buttons = devices.iter().enumerate().map(|(i, device)| {
            let name = if device.is_default {
                "跟随系统".into()
            } else {
                device.name.replace(" (Current Default)", " · 当前默认")
            };
            self.edit(
                format!("device-{i}"),
                name,
                Edit::Device(device.uid.clone()),
            )
            .map(|b| {
                if selected == device.uid {
                    b.primary()
                } else {
                    b.secondary()
                }
            })
            .disabled(locked || p.settings.is_none())
        });
        let levels = div()
            .flex()
            .flex_1()
            .gap(px(3.))
            .items_center()
            .children((0..36).map(|i| {
                let active = meter.unwrap_or(0.) * 36. > i as f32;
                div().flex_1().h(px(12.)).rounded_sm().bg(rgb(if active {
                    0x59d5aa
                } else {
                    0x38465b
                }))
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
        let header = line()
            .child(
                div()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("麦克风"),
            )
            .child(
                self.button("refresh", "刷新设备", || Event::Inputs(Action::Refresh))
                    .ghost()
                    .disabled(locked || p.devices.is_none()),
            );
        section()
            .flex_shrink_0()
            .child(header)
            .when(p.devices.is_none(), |d| d.child(hint("正在获取输入设备…")))
            .when(p.devices.is_some() && devices.len() <= 1, |d| {
                d.child(hint("未检测到麦克风，请连接设备后刷新。"))
            })
            .when(devices.len() > 1 && missing, |d| {
                d.child(hint("指定设备当前不可用，将按原版规则使用系统默认设备。"))
            })
            .child(div().flex().flex_wrap().gap_2().children(buttons))
            .child(line().child(test).child(levels))
            .child(hint(
                "只检测电平，不识别、不写入历史。离开此页或切换应用会停止测试。",
            ))
    }

    fn recognition_section(
        &mut self,
        locked: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let Some(prefs) = self.inputs.settings.as_ref().map(|p| p.asr) else {
            return section().child(hint("正在读取识别设置"));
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
        section()
            .flex_shrink_0()
            .child(
                line()
                    .child(div().font_weight(gpui_kit::FontWeight::SEMIBOLD).child(
                        if prefs.online {
                            "听写识别  ·  千问实时"
                        } else {
                            "听写识别  ·  本地批处理"
                        },
                    ))
                    .child(
                        self.edit("asr-local", "切回本地批处理", Edit::Asr(None))
                            .ghost()
                            .disabled(locked || !prefs.online),
                    ),
            )
            .child(hint(format!(
                "{}  ·  启用后，麦克风音频会实时发送至阿里云百炼（北京）。导入 WAV 仍在本机识别。",
                crate::asr::MODEL
            )))
            .child(
                line()
                    .gap_3()
                    .child(div().text_sm().child("识别 Key"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&key).mask_toggle().disabled(locked)),
                    )
                    .child(save),
            )
    }

    pub(super) fn input_settings(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let locked = self.stage != Stage::Idle || self.inputs.blocked();
        let header = line()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        self.button("back", "‹ 返回听写", || Event::Inputs(Action::Back))
                            .ghost(),
                    )
                    .child(
                        div()
                            .text_xl()
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .child("输入与朗读"),
                    ),
            )
            .child(
                self.button(
                    "toggle",
                    if self.hotkey {
                        "关闭听写热键"
                    } else {
                        "启用听写热键"
                    },
                    || Event::EnableHotkey,
                )
                .disabled(locked || self.inputs.settings.is_none()),
            );
        div()
            .size_full()
            .p_5()
            .flex()
            .flex_col()
            .gap_3()
            .bg(rgb(0x17191e))
            .text_color(rgb(0xe8edf5))
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .id("inputs-scroll")
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(self.recognition_section(locked, w, cx))
                    .child(self.hotkey_section(locked))
                    .when_some(self.inputs.settings.as_ref(), |v, prefs| {
                        v.child(self.read_section(locked, &prefs.read))
                    })
                    .child(self.microphone_section(locked)),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0xaccfff))
                    .child(self.status.clone()),
            )
    }
}
