use super::*;
use crate::i18n::tr;
use crate::{
    audio::device::SYSTEM_DEFAULT_UID,
    hotkey,
    inputs::{Action, Decision, Edit, Shortcut, ShortcutCapture},
};
use gpui_kit::component::input::{Input, InputState};

pub(super) fn group(label: &'static str, body: Div) -> Div {
    group_title(div().child(label), body)
}

pub(super) fn group_title(title: Div, body: Div) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .flex_shrink_0()
        .child(
            title
                .px(px(2.))
                .min_h(px(22.))
                .flex()
                .items_center()
                .text_size(px(FONT))
                .font_weight(FontWeight::SEMIBOLD),
        )
        .child(body)
}

pub(super) fn status(cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .max_w(px(480.))
        .text_size(px(11.))
        .line_height(px(16.5))
        .text_color(cx.theme().foreground.opacity(0.5))
}

pub(super) fn setting_status(
    cx: &App,
    name: &'static str,
    help: &'static str,
    details: Div,
) -> Div {
    row_base(cx, true).child(setting_details(cx, name, help, details))
}

pub(super) fn setting_details(
    cx: &App,
    name: &'static str,
    help: &'static str,
    details: Div,
) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap(px(3.))
        .child(label(cx, name, help))
        .child(details)
}

pub(super) fn panel(cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .px(px(14.))
        .rounded(px(10.))
        .bg(cx.theme().group_box)
}

pub(super) fn setting(cx: &App, name: &'static str, help: &'static str, divider: bool) -> Div {
    row_base(cx, divider).child(label(cx, name, help))
}

pub(super) fn row_base(cx: &App, divider: bool) -> Div {
    line()
        .min_h(px(42.))
        .py(px(6.))
        .gap(px(24.))
        .when(divider, |d| {
            d.border_t_1().border_color(cx.theme().sidebar_border)
        })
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
}

pub(super) fn help(cx: &App, id: &'static str, text: &'static str) -> impl IntoElement + use<> {
    use gpui_kit::TestSupportExt;
    div()
        .id(id)
        .size(px(15.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .text_color(cx.theme().muted_foreground)
        .text_size(px(10.))
        .line_height(px(13.))
        .rounded_full()
        .border_1()
        .border_color(cx.theme().foreground.opacity(0.30))
        .child("?")
        .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(text).build(w, cx))
        .test_support()
}

pub(super) fn label(cx: &App, name: &'static str, text: &'static str) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .text_size(px(FONT))
        .line_height(px(19.5))
        .font_weight(BODY_WEIGHT)
        .child(name)
        .child(help(cx, name, text))
}

pub(super) const FIELD_WIDTH: f32 = 300.;
pub(super) const FONT: f32 = 13.;
// At the same size Core Graphics smooths GPUI glyphs more heavily than
// the original WebKit page with -webkit-font-smoothing: antialiased.
pub(super) const BODY_WEIGHT: FontWeight = if cfg!(target_os = "macos") {
    FontWeight::LIGHT
} else {
    FontWeight::NORMAL
};
pub(super) fn input(state: &gpui_kit::Entity<InputState>) -> Input {
    Input::new(state).text_size(px(FONT)).h(px(28.))
}
fn field(cx: &App, width: f32) -> Div {
    div()
        .w(px(width))
        .h(px(28.))
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(10.))
        .text_size(px(FONT))
        .font_weight(BODY_WEIGHT)
        .border_1()
        .border_color(cx.theme().input)
        .rounded(px(6.))
        .bg(cx.theme().background)
}

impl Shell {
    pub(super) fn picker(
        &self,
        id: &'static str,
        width: f32,
        anchor: gpui_kit::Anchor,
        disabled: bool,
        options: Vec<(String, bool, Edit)>,
        cx: &App,
    ) -> impl IntoElement + use<> {
        self.choice(
            id,
            width,
            anchor,
            disabled,
            options,
            |edit| Event::Inputs(Action::Save(edit)),
            cx,
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn choice<T: Clone + 'static>(
        &self,
        id: &'static str,
        width: f32,
        anchor: gpui_kit::Anchor,
        disabled: bool,
        options: Vec<(String, bool, T)>,
        event: fn(T) -> Event,
        cx: &App,
    ) -> Div {
        let name = options
            .iter()
            .find(|(_, active, _)| *active)
            .map(|(name, _, _)| name.clone())
            .unwrap_or_else(|| tr_format!("请选择", "Select…").into());
        let bus = self.bus.clone();
        dropdown_frame(cx, width, disabled).child(
            dropdown(cx, id, width, name, disabled).dropdown_menu_with_anchor(
                anchor,
                move |mut menu, _, _| {
                    for (name, active, edit) in &options {
                        let tx = bus.clone();
                        let edit = edit.clone();
                        menu = menu.item(menu_label(name).checked(*active).on_click(
                            move |_, _, _| {
                                let _ = tx.try_send(event(edit.clone()));
                            },
                        ));
                    }
                    menu.scrollable(true).max_h(px(280.)).min_w(px(width))
                },
            ),
        )
    }

    fn hold_settings(&self, ms: u32, locked: bool, cx: &App) -> Div {
        let adjust = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                self.edit("shorter", "−", Edit::Hold(ms.saturating_sub(100).max(100)))
                    .disabled(locked || ms <= 100),
            )
            .child(div().w(px(76.)).text_center().child(format!("{ms} ms")))
            .child(
                self.edit("longer", "+", Edit::Hold(ms.saturating_add(100)))
                    .disabled(locked),
            )
            .child(
                self.button("reset-hold", tr("恢复默认"), || {
                    Event::Inputs(Action::Save(Edit::Hold(
                        voicex_core::settings::AppSettings::default().hold_threshold_ms,
                    )))
                })
                .ghost()
                .disabled(locked),
            );
        setting(
            cx,
            tr("长按阈值"),
            tr("按住超过该时长后，松键即结束听写。"),
            true,
        )
        .child(adjust)
    }

    fn interval_field(&mut self, disabled: bool, w: &mut Window, cx: &mut Context<Self>) -> Div {
        use gpui_kit::component::input::InputEvent;
        let current = self.inputs.settings.as_ref().unwrap().timing.window_ms;
        let input = self.double_tap.get_or_insert_with(|| {
            let input = cx.new(|cx| {
                InputState::new(w, cx)
                    .default_value(current.to_string())
                    .validate(|s, _| s.len() <= 3 && s.bytes().all(|b| b.is_ascii_digit()))
            });
            cx.subscribe_in(&input, w, |s, input, event: &InputEvent, w, cx| {
                if input.read(cx).is_composing()
                    || !matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur)
                {
                    return;
                }
                let Some(prefs) = &s.inputs.settings else {
                    return;
                };
                let previous = prefs.timing.window_ms;
                let raw = input.read(cx).value().to_string();
                let ms = crate::inputs::double_tap_ms(&raw, previous);
                if raw != ms.to_string() {
                    input.update(cx, |i, cx| i.set_value(ms.to_string(), w, cx));
                }
                if ms != previous {
                    let _ = s
                        .bus
                        .try_send(Event::Inputs(Action::Save(Edit::Window(ms))));
                }
            })
            .detach();
            input
        });
        div()
            .w(px(140.))
            .child(self::input(input).suffix("ms").disabled(disabled))
    }

    pub(super) fn shortcut_review(&self, target: Shortcut, cx: &App) -> Option<Div> {
        let ShortcutCapture::Review {
            id,
            which,
            binding,
            message,
        } = self.inputs.capture.as_ref()?
        else {
            return None;
        };
        if *which != target {
            return None;
        }
        let (title, divider) = match target {
            Shortcut::Dictation => (tr("录音热键"), false),
            Shortcut::Reading(kind) => (
                crate::reading::kind_label(kind),
                kind != crate::tts::reading::ReadKind::Read,
            ),
        };
        let id = *id;
        let action = |name: &'static str, label: &'static str, decision| {
            self.button(name, label, move || {
                Event::Inputs(Action::ResolveShortcut(id, decision))
            })
            .small()
        };
        let candidate = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_2()
            .gap_y(px(3.))
            .text_size(px(FONT))
            .child(title)
            .child(
                div()
                    .max_w_full()
                    .rounded(px(5.))
                    .px(px(6.))
                    .py(px(1.))
                    .bg(cx.theme().warning.opacity(0.13))
                    .font_weight(FontWeight::MEDIUM)
                    .child(hotkey::label(binding)),
            );
        Some(
            row_base(cx, divider)
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(candidate)
                        .child(hint(cx, *message)),
                )
                .child(
                    line()
                        .flex_shrink_0()
                        .gap_1()
                        .child(action("shortcut-cancel", tr("取消"), Decision::Cancel).ghost())
                        .child(action("shortcut-keep", tr("仍然使用"), Decision::Keep))
                        .child(action("shortcut-retry", tr("重新录制"), Decision::Retry).primary()),
                ),
        )
    }

    pub(super) fn hotkey_section(
        &mut self,
        locked: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let pane = &self.inputs;
        let prefs = pane.settings.as_ref().unwrap();
        let capturing = matches!(pane.recording(), Some((_, Shortcut::Dictation)));
        let shortcut = if capturing {
            tr("请按下热键…").into()
        } else {
            pane.label()
        };
        let custom = prefs.binding != Some(hotkey::default_binding());
        let controls = div()
            .w(px(300.))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                field(cx, 246.)
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(shortcut)),
            )
            .child(
                self.button(
                    "capture",
                    if capturing {
                        tr("取消")
                    } else {
                        tr("录制")
                    },
                    || Event::Inputs(Action::Capture(Shortcut::Dictation)),
                )
                .disabled(locked && !capturing),
            )
            .when(custom, |d| {
                d.child(
                    self.edit(
                        "reset-key",
                        tr("恢复默认"),
                        Edit::Hotkey(Shortcut::Dictation, None),
                    )
                    .ghost()
                    .disabled(locked),
                )
            });
        let timing = prefs.timing;
        let on = timing.trigger == crate::gesture::TranslationTriggerMode::DoubleTap;
        let active = timing.translation && on;
        let legend = div()
            .flex()
            .gap(px(6.))
            .child(super::overview::pill(cx, tr("单击"), tr("免按说话"), false))
            .child(super::overview::pill(cx, tr("长按"), tr("按住说话"), false))
            .when(active, |d| {
                d.child(super::overview::pill(cx, tr("双击"), tr("翻译"), false))
            });
        let trigger = self.picker(
            "double-tap",
            300.,
            gpui_kit::Anchor::TopRight,
            locked || !timing.translation,
            vec![
                (tr("双击热键").into(), on, Edit::DoubleTap(true)),
                (tr("关闭").into(), !on, Edit::DoubleTap(false)),
            ],
            cx,
        );
        let note = if !timing.translation {
            Some(tr("请先在 LLM 设置中开启翻译模式"))
        } else if active && !prefs.polish.configured() {
            Some(tr("请先配置模型和密钥"))
        } else {
            None
        };
        let double = self.interval_field(locked || !active, w, cx);
        let body = panel(cx)
            .child(
                self.shortcut_review(Shortcut::Dictation, cx)
                    .unwrap_or_else(|| {
                        row_base(cx, false)
                            .child(label(
                                cx,
                                tr("录音热键"),
                                tr("单击开始听写，再次单击结束。长按时松开结束。"),
                            ))
                            .child(controls)
                    }),
            )
            .child(self.hold_settings(timing.hold_ms as u32, locked, cx))
            .child(
                row_base(cx, true)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .flex_wrap()
                            .child(label(
                                cx,
                                tr("翻译触发方式"),
                                tr("双击热键，说完直接翻译。"),
                            ))
                            .when_some(note, |d, n| d.child(hint(cx, n).text_size(px(11.)))),
                    )
                    .child(trigger),
            )
            .child(
                row_base(cx, true)
                    .child(label(
                        cx,
                        tr("双击时间窗口"),
                        tr("两次按键之间允许的最长间隔为 250 至 700 毫秒。双击常被漏判就调大。"),
                    ))
                    .child(double),
            );
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(6.))
            .child(
                line()
                    .px(px(2.))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(tr("热键")))
                    .child(legend),
            )
            .child(body)
    }

    pub(super) fn injection_section(&self, locked: bool, cx: &App) -> Div {
        use crate::injector::TextInjectionMode::*;
        let mode = self.inputs.settings.as_ref().unwrap().injection;
        let picker = self.picker(
            "injection-mode",
            300.,
            gpui_kit::Anchor::BottomRight,
            locked,
            vec![
                (
                    tr("剪贴板粘贴").into(),
                    mode == Pasteboard,
                    Edit::Injection(Pasteboard),
                ),
                (
                    tr("模拟键入").into(),
                    mode == Typing,
                    Edit::Injection(Typing),
                ),
            ],
            cx,
        );
        group(
            tr("文字注入"),
            panel(cx)
                .child(
                    row_base(cx, false)
                        .child(label(
                            cx,
                            tr("注入方式"),
                            if cfg!(target_os = "macos") {
                                tr("本机模拟键入支持长文本和多段文字。开头换行、制表符等情况会改用粘贴。")
                            } else {
                                tr("模拟键入遇到长文本、换行或制表符时，会自动改用剪贴板粘贴。")
                            },
                        ))
                        .child(picker),
                )
                .child(self.tracking_setting(locked, cx))
                .child(self.app_overrides(locked, cx)),
        )
    }

    fn recording_duration_row(
        &self,
        timing: crate::session::Timing,
        locked: bool,
        cx: &App,
    ) -> Div {
        let name = tr("最长录音时长");
        let help = tr("达到时长后自动结束录音。选择「不限制」仍需遵守当前识别服务的时长上限。");
        let limit = timing
            .provider_limit
            .filter(|&n| timing.minutes == 0 || timing.minutes > n);
        let row = if timing.minutes == 0 || limit.is_some() {
            let mut details = status(cx);
            if let Some(minutes) = limit {
                details = details.child(div().text_color(cx.theme().warning).child(tr_format!(
                    "当前模式单次录音最长 {minutes} 分钟，接近上限时会自动停止。",
                    "This mode stops automatically near its {minutes}-minute limit."
                )));
            }
            if timing.minutes == 0 {
                details = details.child(tr("整段识别和录后精修会占用更多内存，长录音建议分段。"));
            }
            setting_status(cx, name, help, details)
        } else {
            setting(cx, name, help, true)
        };
        let mut minutes = vec![0, 1, 5, 10, 30];
        // Keep a previously saved custom duration visible until the user changes it.
        if !minutes.contains(&timing.minutes) {
            minutes.push(timing.minutes);
            minutes.sort_unstable();
        }
        let options = minutes
            .into_iter()
            .map(|n| {
                let title = match n {
                    0 => tr("不限制").into(),
                    1 => tr("1 分钟").into(),
                    _ => tr_format!("{n} 分钟", "{n} minutes"),
                };
                (title, n == timing.minutes, Edit::RecordingMinutes(n))
            })
            .collect();
        row.child(self.picker(
            "recording-minutes",
            140.,
            gpui_kit::Anchor::TopRight,
            locked,
            options,
            cx,
        ))
    }

    fn output_mute_row(&self, enabled: bool, locked: bool, cx: &App) -> Div {
        use crate::audio::output_mute::OutputMuteSupport;
        let name = tr("录音时静音");
        let help = tr(
            "录音期间静音系统默认输出，结束后恢复原状态。只切换静音，不改音量，音乐会继续播放。",
        );
        let details = self.inputs.mute_status.as_ref().and_then(|state| {
            let device = match &state.output {
                OutputMuteSupport::Supported { device }
                | OutputMuteSupport::Unsupported { device }
                    if enabled =>
                {
                    Some(tr_format!(
                        "当前输出设备 · {device}",
                        "Output device · {device}"
                    ))
                }
                _ => None,
            };
            let warning = mute_warning(state, enabled);
            (device.is_some() || warning.is_some()).then(|| {
                status(cx).children(device).when_some(warning, |d, text| {
                    d.child(div().text_color(cx.theme().warning).child(text))
                })
            })
        });
        let row = match details {
            Some(details) => setting_status(cx, name, help, details),
            None => setting(cx, name, help, true),
        };
        let bus = self.bus.clone();
        row.child(
            Switch::new("mute-output")
                .checked(enabled)
                .disabled(locked)
                .accessibility_label(name)
                .on_change(move |on, _, _| {
                    let _ = bus.try_send(Event::Inputs(Action::Save(Edit::MuteOutput(*on))));
                }),
        )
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
                    tr("跟随系统").into()
                } else {
                    device.name.replace(" (Current Default)", tr("（默认）"))
                };
                (
                    name,
                    device.uid == selected,
                    Edit::Device(device.uid.clone()),
                )
            })
            .collect::<Vec<_>>();
        let picker = self.picker(
            "device-picker",
            264.,
            gpui_kit::Anchor::TopRight,
            locked || devices.len() <= 1,
            options,
            cx,
        );
        let prefs = p.settings.as_ref().unwrap();
        let bus = self.bus.clone();
        let sound = Switch::new("ready-sound")
            .checked(prefs.ready_sound)
            .accessibility_label(tr("开始录音提示音"))
            .disabled(locked)
            .on_change(move |on, _, _| {
                let _ = bus.try_send(Event::Inputs(Action::Save(Edit::ReadySound(*on))));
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
                    tr("停止测试")
                } else {
                    tr("测试电平")
                },
                || Event::Inputs(Action::Test),
            )
            .disabled(!testing && (locked || p.settings.is_none() || devices.len() <= 1));
        let refresh = self
            .button("refresh", "", || Event::Inputs(Action::Refresh))
            .icon(gpui_kit::component::IconName::RefreshCw)
            .tooltip(tr("刷新设备"))
            .ghost()
            .disabled(locked || p.devices.is_none());
        let body = panel(cx)
            .child(
                setting(
                    cx,
                    tr("输入设备"),
                    tr("选择听写使用的麦克风，系统默认会跟随系统输入。"),
                    false,
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(picker)
                        .child(refresh),
                ),
            )
            .when(p.devices.is_none(), |d| {
                d.child(hint(cx, tr("正在获取输入设备…")))
            })
            .when(p.devices.is_some() && devices.len() <= 1, |d| {
                d.child(hint(cx, tr("未检测到麦克风，请连接设备后刷新。")))
            })
            .when(devices.len() > 1 && missing, |d| {
                d.child(hint(
                    cx,
                    tr("指定设备当前不可用，将按原版规则使用系统默认设备。"),
                ))
            })
            .child(
                setting(
                    cx,
                    tr("音量电平"),
                    tr("测试当前输入设备的信号，不保存录音或发送给识别服务。"),
                    true,
                )
                .child(levels)
                .child(test),
            )
            .child(
                row_base(cx, true)
                    .child(label(
                        cx,
                        tr("开始录音提示音"),
                        tr("麦克风就绪可开始说话时播放一声柔和提示音。"),
                    ))
                    .child(sound),
            )
            .child(self.output_mute_row(prefs.mute_output, locked, cx))
            .child(self.recording_duration_row(prefs.timing, locked, cx));
        group(tr("录音"), body)
    }
}

fn mute_warning(
    state: &crate::audio::output_mute::OutputMuteStatus,
    enabled: bool,
) -> Option<String> {
    use crate::audio::output_mute::OutputMuteSupport;
    if let Some(message) = &state.recovery_error {
        return Some(tr_format!(
            "无法读写声音恢复记录，正在重试 · {message}",
            "Retrying audio recovery storage · {message}"
        ));
    }
    let devices = state
        .pending_restores
        .iter()
        .filter(|d| !d.disconnected)
        .map(|d| match &d.error {
            Some(reason) => format!("{} ({reason})", d.device),
            None => d.device.clone(),
        })
        .collect::<Vec<_>>()
        .join(", ");
    if !devices.is_empty() {
        return Some(tr_format!(
            "正在自动恢复设备声音 · {devices}",
            "Restoring output audio · {devices}"
        ));
    }
    if !enabled && !state.recording {
        return None;
    }
    match &state.output {
        OutputMuteSupport::Unsupported { .. } => {
            Some(tr("此设备不支持软件静音，录音时声音不会被静音。").into())
        }
        OutputMuteSupport::NoDevice => Some(tr("当前没有可用的默认输出设备。").into()),
        OutputMuteSupport::Error { message } => Some(tr_format!(
            "输出设备静音失败 · {message}",
            "Output mute error · {message}"
        )),
        OutputMuteSupport::Supported { .. } => None,
    }
}

pub(super) fn menu_label(name: &str) -> PopupMenuItem {
    let title = name.to_string();
    PopupMenuItem::element(move |_, _| {
        div()
            .min_h(px(28.))
            .flex()
            .items_center()
            .px(px(2.))
            .text_size(px(FONT))
            .line_height(px(19.5))
            .font_weight(BODY_WEIGHT)
            .child(title.clone())
    })
    .accessibility_label(name.to_string())
}

// The button clips tall children and replaces its own hover style.
// Paint the border outside it so the whole ring remains visible.
fn dropdown_frame(cx: &App, width: f32, disabled: bool) -> Div {
    div()
        .flex()
        .w(px(width))
        .h(px(28.))
        .rounded(px(6.))
        .border_1()
        .border_color(cx.theme().input)
        .bg(cx.theme().background)
        .when(!disabled, |d| {
            d.hover(|s| s.border_color(cx.theme().primary))
        })
}
fn dropdown(
    cx: &App,
    id: impl Into<gpui_kit::ElementId>,
    width: f32,
    title: String,
    disabled: bool,
) -> Button {
    Button::new(id)
        .ghost()
        .compact()
        .accessibility_label(title.clone())
        .disabled(disabled)
        .w(px(width - 2.))
        .h_full()
        .px(px(11.))
        .py_0()
        .rounded(px(5.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(FONT))
                .font_weight(BODY_WEIGHT)
                .line_height(px(19.5))
                .text_color(
                    cx.theme()
                        .foreground
                        .opacity(if disabled { 0.4 } else { 0.88 }),
                )
                .child(title),
        )
        .child(
            Icon::new(gpui_kit::component::IconName::ChevronDown)
                .with_size(px(16.))
                .text_color(cx.theme().foreground.opacity(0.27)),
        )
}

// Menu items commit one complete selection. Closing the menu without a change is a no-op.
pub(super) fn selection<T: Clone + PartialEq + 'static, I: IntoIterator<Item = (String, T)>>(
    id: &'static str,
    disabled: bool,
    choices: I,
    value: T,
    change: fn(&mut Shell, T, &mut Window, &mut Context<Shell>),
    cx: &Context<Shell>,
) -> impl IntoElement + use<T, I> {
    selection_sized(id.into(), FIELD_WIDTH, disabled, choices, value, change, cx)
}

pub(super) fn selection_sized<
    T: Clone + PartialEq + 'static,
    I: IntoIterator<Item = (String, T)>,
>(
    id: gpui_kit::ElementId,
    width: f32,
    disabled: bool,
    choices: I,
    value: T,
    change: fn(&mut Shell, T, &mut Window, &mut Context<Shell>),
    cx: &Context<Shell>,
) -> impl IntoElement + use<T, I> {
    picker(
        id,
        width,
        disabled,
        choices,
        value,
        move |s, v, w, cx| {
            change(s, v, w, cx);
            s.commit_choice(cx);
        },
        cx,
    )
}

// Browsing a model or download source is local to the picker, not an edit.
pub(super) fn picker<V: 'static, T, I, F>(
    id: gpui_kit::ElementId,
    width: f32,
    disabled: bool,
    choices: I,
    value: T,
    change: F,
    cx: &Context<V>,
) -> impl IntoElement + use<V, T, I, F>
where
    T: Clone + PartialEq + 'static,
    I: IntoIterator<Item = (String, T)>,
    F: Fn(&mut V, T, &mut Window, &mut Context<V>) + Copy + 'static,
{
    picker_with_availability(
        id,
        width,
        disabled,
        choices.into_iter().map(|(label, v)| (label, v, true)),
        value,
        change,
        cx,
    )
}

pub(super) fn picker_with_availability<V: 'static, T, I, F>(
    id: gpui_kit::ElementId,
    width: f32,
    disabled: bool,
    choices: I,
    value: T,
    change: F,
    cx: &Context<V>,
) -> impl IntoElement + use<V, T, I, F>
where
    T: Clone + PartialEq + 'static,
    I: IntoIterator<Item = (String, T, bool)>,
    F: Fn(&mut V, T, &mut Window, &mut Context<V>) + Copy + 'static,
{
    let options: Vec<_> = choices.into_iter().collect();
    let title = options
        .iter()
        .find(|(_, v, _)| *v == value)
        .map(|(label, _, _)| label.clone())
        .unwrap_or_else(|| tr_format!("请选择", "Select…"));
    let shell = cx.entity().downgrade();
    dropdown_frame(cx, width, disabled).child(
        dropdown(cx, id, width, title, disabled).dropdown_menu_with_anchor(
            gpui_kit::Anchor::TopRight,
            move |mut menu, _, _| {
                for (label, v, enabled) in &options {
                    let handle = shell.clone();
                    let picked = v.clone();
                    let selected = *v == value;
                    menu = menu.item(
                        menu_label(label)
                            .checked(selected)
                            .disabled(!*enabled)
                            .on_click(move |_, w, cx| {
                                let _ = handle.update(cx, |s, cx| {
                                    if selected {
                                        return;
                                    }
                                    change(s, picked.clone(), w, cx);
                                    cx.notify();
                                });
                            }),
                    );
                }
                menu.scrollable(true).max_h(px(280.)).min_w(px(width))
            },
        ),
    )
}
