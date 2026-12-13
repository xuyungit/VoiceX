use crate::dictation::History;
use crate::{
    Bus, Event,
    hud::state::VisualStyleMode as Style,
    replay::{Replay, Step},
};
use gpui_kit::base::Disableable;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::{
    Context, ScrollHandle, Window, component::button::Button, div, point, prelude::*, px, rgb,
};
use voicex_core::{
    dictation::{Source, Stage},
    local_asr,
    storage::HistoryRecord,
};
mod inputs;
mod polish;
mod reading;
pub struct Shell {
    pub polish_form: Option<polish::Form>,
    pub asr_key: Option<gpui_kit::Entity<gpui_kit::component::input::InputState>>,
    pub inputs: crate::inputs::Panel,
    interactive: bool,
    pub stage: Stage,
    pub hotkey: bool,
    pub history: Option<History>,
    pub pending: Option<HistoryRecord>,
    pub confirm_delete: Option<String>,
    pub storage_error: Option<String>,
    pub bus: Bus,
    pub status: String,
    pub style: Style,
    pub scroll: ScrollHandle,
    pub live: bool,
    pub rows: Vec<Step>,
}
impl Shell {
    pub fn new(bus: Bus, live: bool, interactive: bool) -> Self {
        Self {
            inputs: Default::default(),
            polish_form: None,
            asr_key: None,
            interactive,
            stage: Stage::Idle,
            hotkey: live,
            history: None,
            pending: None,
            confirm_delete: None,
            storage_error: None,
            bus,
            style: Style::Enhanced,
            status: if live {
                "等待全局热键".into()
            } else {
                if interactive {
                    "按钮和文件只存历史 · 开启全局热键后会自动输入到当前光标处".into()
                } else {
                    "就绪".into()
                }
            },
            scroll: ScrollHandle::new(),
            live,
            rows: Replay::load().events,
        }
    }
    pub fn advance(&self, tick: u32) {
        let y = (tick % 480) as f32;
        self.scroll
            .set_offset(point(px(0.), px(-((y.min(480. - y)) * 6.))));
    }
}
impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::trace::mark(
            0,
            format!(
                "shell visible={} offset={:.0} style={:?}",
                window.is_visible(),
                f32::from(self.scroll.offset().y),
                self.style
            ),
        );
        if let Some(form) = &self.polish_form {
            return self.polish_settings(form, cx).into_any_element();
        }
        if self.inputs.open {
            return self.input_settings(window, cx).into_any_element();
        }
        if self.interactive {
            return self.workspace(cx).into_any_element();
        }
        let action = |id: &'static str, label: &'static str, event: fn() -> Event, active: bool| {
            let bus = self.bus.clone();
            if active {
                div()
                    .px_3()
                    .h(px(28.))
                    .rounded_md()
                    .bg(rgb(0x265dbc))
                    .text_color(rgb(0xffffff))
                    .flex()
                    .items_center()
                    .child(label)
                    .into_any_element()
            } else {
                Button::new(id)
                    .label(label)
                    .on_click(move |_, _, _| {
                        let _ = bus.try_send(event());
                    })
                    .into_any_element()
            }
        };
        div()
            .size_full()
            .bg(rgb(0x1b1c1f))
            .text_color(rgb(0xe9ecf2))
            .flex()
            .flex_col()
            .p_6()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .child("VoiceX  /  HUD 对照"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(0xa4b4cb))
                            .child(if self.live {
                                "实录模式　按住 F8 说话，Esc 取消"
                            } else {
                                "离线回放　麦克风关闭"
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(action(
                        "classic",
                        "Classic",
                        || Event::Style(Style::Classic),
                        self.style == Style::Classic,
                    ))
                    .child(action(
                        "enhanced",
                        "Enhanced",
                        || Event::Style(Style::Enhanced),
                        self.style == Style::Enhanced,
                    ))
                    .child(action("play", "回放 32 秒", || Event::Preview, false))
                    .child(action("stop", "停止", || Event::Cancel, false))
                    .child(action("hide", "藏入托盘", || Event::Hide, false))
                    .child(action("quit", "退出", || Event::Quit, false)),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0x91baff))
                    .child(self.status.clone()),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0xa6aab3))
                    .child("合成时间线　·　循环列表用于滚动负载测试"),
            )
            .child(
                div()
                    .id("replay")
                    .track_scroll(&self.scroll)
                    .overflow_y_scroll()
                    .flex_1()
                    .min_h_0()
                    .rounded_lg()
                    .bg(rgb(0x232428))
                    .children(
                        self.rows
                            .iter()
                            .cycle()
                            .take(self.rows.len() * 4)
                            .enumerate()
                            .map(|(i, Step(ms, cue, text, pending))| {
                                div()
                                    .px_4()
                                    .h(px(42.))
                                    .flex()
                                    .items_center()
                                    .gap_4()
                                    .border_b_1()
                                    .border_color(rgb(0x303136))
                                    .child(
                                        div()
                                            .w(px(72.))
                                            .flex_shrink_0()
                                            .text_color(rgb(0x9aabbe))
                                            .child(format!(
                                                "{:05.2} s",
                                                32. * (i / self.rows.len()) as f32
                                                    + *ms as f32 / 1000.
                                            )),
                                    )
                                    .child(
                                        div().w(px(105.)).flex_shrink_0().child(format!("{cue:?}")),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .truncate()
                                            .text_color(rgb(0xb8becb))
                                            .child(format!("{text}{pending}")),
                                    )
                            }),
                    ),
            )
            .into_any_element()
    }
}

impl Shell {
    fn button(
        &self,
        id: impl Into<gpui_kit::ElementId>,
        label: impl Into<gpui_kit::SharedString>,
        action: impl Fn() -> Event + 'static,
    ) -> Button {
        let tx = self.bus.clone();
        Button::new(id)
            .label(label.into())
            .on_click(move |_, _, _| {
                let _ = tx.try_send(action());
            })
    }

    fn entry(
        &self,
        row: &HistoryRecord,
        pending: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let key = row.id.clone();
        let deleting = self.confirm_delete.as_ref() == Some(&key);
        let time = chrono::DateTime::parse_from_rfc3339(&row.timestamp)
            .map(|t| {
                t.with_timezone(&chrono::Local)
                    .format("%m-%d  %H:%M")
                    .to_string()
            })
            .unwrap_or_default();
        let text = row.edited_text.as_ref().unwrap_or(&row.text).clone();
        let tx = self.bus.clone();
        let body = text.clone();
        let controls =
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    Button::new(format!("copy-{key}"))
                        .label("复制")
                        .ghost()
                        .on_click(move |_, _, _| {
                            let _ = tx.try_send(Event::Copy(text.clone()));
                        }),
                )
                .when(deleting, |el| {
                    el.child(Button::new("cancel-delete").label("取消").ghost().on_click(
                        cx.listener(|s, _, _, cx| {
                            s.confirm_delete = None;
                            cx.notify();
                        }),
                    ))
                })
                .when(!pending, |el| {
                    el.child(
                        Button::new(format!("delete-{key}"))
                            .label(if deleting { "确认删除" } else { "删除" })
                            .map(|b| if deleting { b.danger() } else { b.ghost() })
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if s.confirm_delete.as_ref() == Some(&key) {
                                    let _ = s.bus.try_send(Event::Delete(key.clone()));
                                    s.confirm_delete = None;
                                } else {
                                    s.confirm_delete = Some(key.clone());
                                }
                                cx.notify();
                            })),
                    )
                });
        div()
            .flex()
            .flex_col()
            .px_4()
            .pt_2()
            .pb_3()
            .gap_1()
            .border_b_1()
            .border_color(rgb(0x323742))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_xs().text_color(rgb(0xa4afc2)).child(
                        if row.mode == voicex_core::storage::HISTORY_MODE_TRANSLATE_READ {
                            format!("{time}     ·     翻译朗读")
                        } else {
                            format!(
                                "{time}     ·     {:.1} 秒{}{}",
                                row.duration_ms as f64 / 1000.,
                                if row.mode.starts_with(
                                    voicex_core::storage::HISTORY_MODE_TRANSLATE_PREFIX
                                ) {
                                    "     ·     英文翻译"
                                } else if row.llm_invoked {
                                    if row.original_text.is_some() {
                                        "     ·     已润色"
                                    } else {
                                        "     ·     已调用润色"
                                    }
                                } else {
                                    ""
                                },
                                if pending {
                                    "     ·     尚未保存"
                                } else {
                                    ""
                                }
                            )
                        },
                    ))
                    .child(controls),
            )
            .child(
                div()
                    .w_full()
                    .text_base()
                    .text_color(rgb(0xe3e9f3))
                    .child(body),
            )
    }

    fn workspace(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let busy = self.stage != Stage::Idle;
        let online = self.inputs.settings.as_ref().is_some_and(|s| s.asr.online);
        let enabled = self.inputs.model_configured();
        let label = self.inputs.label();
        let loading = self.inputs.settings.is_none() || self.inputs.saving;
        let toggle = format!(
            "{} {}",
            if self.hotkey { "关闭" } else { "启用" },
            if label.chars().count() > 10 {
                "热键"
            } else {
                &label
            }
        );
        let settings = self
            .button("input-settings", "输入与朗读", || {
                Event::Inputs(crate::inputs::Action::Open)
            })
            .ghost()
            .disabled(busy || self.inputs.saving);
        let primary = match self.stage {
            Stage::Idle => "开始听写",
            Stage::Active(Source::Button) if online => "结束听写",
            Stage::Active(Source::Button) => "结束并识别",
            Stage::Active(Source::Reading) => "停止朗读",
            Stage::Active(Source::Preview) => "停止回放",
            _ => "取消",
        };
        let totals = self
            .history
            .as_ref()
            .map(|h| {
                format!(
                    "听写 {} 次 · {} 字    朗读 {} 次 · {} 字",
                    h.totals.total_recording_count,
                    h.totals.total_characters,
                    h.totals.tts.read_count
                        + h.totals.tts.translate_count
                        + h.totals.tts.summary_count,
                    h.totals.tts.characters
                )
            })
            .unwrap_or_default();
        let list = self
            .pending
            .iter()
            .map(|r| (r, true))
            .chain(
                self.history
                    .iter()
                    .flat_map(|h| h.rows.iter().map(|r| (r, false))),
            )
            .map(|(r, pending)| self.entry(r, pending, cx))
            .collect::<Vec<_>>();
        let blank = list.is_empty();
        let style = |id, label, event: fn() -> Event, active| {
            self.button(id, label, event)
                .map(|b| if active { b.secondary() } else { b.ghost() })
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_5()
            .bg(rgb(0x17191e))
            .text_color(rgb(0xe8edf5))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex().items_center().gap(px(3.)).mr_1().children(
                                [9., 18., 25., 16., 8.].into_iter().map(|height| {
                                    div()
                                        .w(px(3.))
                                        .h(px(height))
                                        .rounded_full()
                                        .bg(rgb(0x78b8ff))
                                }),
                            ))
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(gpui_kit::FontWeight::BOLD)
                                    .child("VoiceX"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .bg(rgb(0x233450))
                                    .text_color(rgb(0x99c4ff))
                                    .child(concat!("LAB ", env!("CARGO_PKG_VERSION"))),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(self.polish_button(cx))
                            .child(
                                div()
                                    .ml_2()
                                    .text_xs()
                                    .text_color(rgb(0xa5aec0))
                                    .mr_1()
                                    .child("HUD"),
                            )
                            .child(style(
                                "classic",
                                "Classic",
                                || Event::Style(Style::Classic),
                                self.style == Style::Classic,
                            ))
                            .child(style(
                                "enhanced",
                                "Enhanced",
                                || Event::Style(Style::Enhanced),
                                self.style == Style::Enhanced,
                            ))
                            .child(
                                self.button("preview", "预览", || Event::Preview)
                                    .ghost()
                                    .disabled(busy),
                            )
                            .child(self.button("quit", "退出", || Event::Quit).ghost()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .rounded_xl()
                    .bg(rgb(0x202835))
                    .border_1()
                    .border_color(rgb(0x303e53))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        div()
                                            .text_lg()
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .child(if online { "实时听写" } else { "本地听写" }),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(0x9cacc5))
                                            .child(if online { crate::asr::MODEL } else { local_asr::model_label() }),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        settings,
                                    )
                                    .child(
                                        self.button(
                                            "hotkey",
                                            toggle,
                                            || Event::EnableHotkey,
                                        )
                                        .ghost()
                                        .disabled(busy || loading),
                                    )
                                    .child(
                                        self.button("file", "导入 WAV", || Event::PickFile)
                                            .disabled(busy),
                                    )
                                    .child(
                                        self.button("record", primary, || Event::Toggle)
                                            .disabled(!busy && loading)
                                            .map(|b| if busy { b.danger() } else { b.primary() }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(0xaccfff))
                            .child(self.status.clone()),
                    ),
            )
            .when_some(self.storage_error.clone(), |d, error| {
                d.child(div().text_sm().text_color(rgb(0xffab92)).child(error))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .mt_1()
                    .child(
                        div()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child("最近记录"),
                    )
                    .child(div().text_xs().text_color(rgb(0x9ca9bd)).child(totals)),
            )
            .child(
                div()
                    .id("history")
                    .track_scroll(&self.scroll)
                    .overflow_y_scroll()
                    .flex_1()
                    .min_h_0()
                    .rounded_lg()
                    .bg(rgb(0x202329))
                    .when(blank, |d| {
                        d.child(
                            div()
                                .size_full()
                                .flex()
                                .flex_col()
                                .items_center()
                                .justify_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_color(rgb(0xc6d1e1))
                                        .child("听写和翻译朗读会显示在这里"),
                                )
                                .child(div().text_sm().text_color(rgb(0x93a2bb)).child(
                                    format!("按住 {label} 说话，或点按开始、再按结束。文字写入发送时聚焦的输入框。"),
                                )),
                        )
                    })
                    .children(list),
            )
            .child(div().text_xs().text_color(rgb(0x99a4b4)).child(
                match (online, enabled) {
                    (true, true) => "千问实时 · 音频发送至百炼 · 润色和翻译会发送文字至所选服务 · 导入文件在本机识别",
                    (true, false) => "千问实时 · 麦克风音频发送至百炼 · 导入文件在本机识别 · 文字保存在 Lab 历史",
                    (false, true) => "本机识别 · 润色和翻译会发送文字至所选服务 · 原音不落盘 · Lab 历史保留 30 天",
                    (false, false) => "仅在本机处理  ·  原音不落盘  ·  文字在 Lab 独立目录保留 30 天，显示最近 50 条",
                },
            ))
    }
}
