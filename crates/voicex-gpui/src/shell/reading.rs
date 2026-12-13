use super::inputs::{hint, line, section};
use super::*;
use crate::{
    hotkey,
    inputs::{Action, Edit, Shortcut},
    reading::{Engine, Preferences},
};

impl Shell {
    pub(super) fn read_section(&self, locked: bool, read: &Preferences) -> gpui_kit::Div {
        let pane = &self.inputs;
        let capturing = matches!(pane.capture, Some((_, Shortcut::Read)));
        let label = if capturing {
            "请按下热键…".into()
        } else {
            hotkey::label(&read.binding)
        };
        let active = pane.read_enabled;
        let stop = self.stage == Stage::Active(Source::Reading);
        let key = line().child(div().text_sm().child("朗读热键")).child(
            div()
                .flex()
                .gap_2()
                .items_center()
                .child(div().text_sm().text_color(rgb(0x9bcaff)).child(label))
                .child(
                    self.button(
                        "record-read",
                        if capturing { "取消" } else { "录制热键" },
                        || Event::Inputs(Action::Capture(Shortcut::Read)),
                    )
                    .disabled(locked && !capturing),
                )
                .child(
                    self.edit("reset-read", "恢复默认", Edit::Hotkey(Shortcut::Read, None))
                        .ghost()
                        .disabled(
                            locked || read.binding == hotkey::Binding::default_read_selection(),
                        ),
                ),
        );
        let toggle = self
            .button(
                "enable-read",
                if stop {
                    "停止朗读"
                } else if active {
                    "关闭朗读热键"
                } else {
                    "启用朗读热键"
                },
                if stop {
                    || Event::Cancel
                } else {
                    || Event::Inputs(Action::ToggleReading)
                },
            )
            .disabled(locked && !stop);
        let mut body = section()
            .flex_shrink_0()
            .child(
                line()
                    .child(
                        div()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child("选中文字朗读"),
                    )
                    .child(if active {
                        toggle.primary()
                    } else {
                        toggle.secondary()
                    }),
            )
            .child(key)
            .child(hint(
                "切到其他应用，选中文字后按一次朗读。再按一次或 Esc 停止。请与正式版错开热键。",
            ));
        let select = |engine: Engine, name: &'static str| {
            let b = self
                .edit(engine.id(), name, Edit::Provider(engine))
                .disabled(locked);
            if Some(engine) == read.engine {
                b.primary()
            } else {
                b.secondary()
            }
        };
        let choices = div().flex().gap_2();
        #[cfg(target_os = "macos")]
        let choices = choices.child(select(Engine::System, "系统语音"));
        body = body.child(
            line()
                .child(div().text_sm().child("朗读引擎"))
                .child(choices.child(select(Engine::Edge, "Edge 在线"))),
        );
        let Some(engine) = read.engine else {
            return body.child(hint("请选择朗读引擎"));
        };
        let cloud = engine == Engine::Edge;
        if cloud {
            body = body.child(hint(
                "Edge 会将朗读文本发送给微软。开启无选区朗读时，文本也可能来自剪贴板。",
            ));
        }
        let plan = &read.plan;
        let say = !cloud && plan.request.voice.is_none();
        let current = plan.request.voice.as_deref().unwrap_or("系统默认");
        let name = pane
            .voices
            .as_ref()
            .and_then(|list| list.iter().find(|v| v.id == current))
            .map(|v| v.name.as_str())
            .unwrap_or(current);
        let bus = self.bus.clone();
        let list = Button::new("list-voices")
            .label(if pane.loading.is_some() {
                "加载中…"
            } else if pane.voices_open {
                "收起"
            } else if cloud && pane.voices.is_none() {
                "获取在线音色"
            } else {
                "选择音色"
            })
            .disabled(locked || pane.loading.is_some())
            .on_click(move |_, _, _| {
                let _ = bus.try_send(Event::Inputs(Action::ListVoices(engine)));
            });
        body = body.child(
            line()
                .child(div().text_sm().child("音色"))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .text_color(rgb(0x9bcaff))
                        .child(name.to_owned()),
                )
                .child(list),
        );
        if pane.voices_open
            && let Some(voices) = &pane.voices
        {
            let buttons = voices.iter().enumerate().map(|(i, voice)| {
                let b = self
                    .edit(
                        format!("voice-{i}"),
                        format!("{} · {}", voice.name, voice.language),
                        Edit::Voice(engine, voice.id.clone()),
                    )
                    .disabled(locked);
                if voice.id == current {
                    b.primary()
                } else {
                    b.secondary()
                }
            });
            body = body.child(
                div()
                    .id("voices")
                    .max_h(px(196.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .when(!cloud, |v| {
                        v.child(
                            self.edit(
                                "default-voice",
                                "系统默认",
                                Edit::Voice(engine, String::new()),
                            )
                            .disabled(locked),
                        )
                    })
                    .children(buttons),
            );
        }
        let rate = plan.request.rate.unwrap_or(0.5);
        body = body.child(
            line().child(div().text_sm().child("语速")).child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        self.edit(
                            "read-slower",
                            "−",
                            Edit::Rate(engine, (rate - 0.05).max(0.25)),
                        )
                        .disabled(locked || rate <= 0.25),
                    )
                    .child(
                        div()
                            .text_sm()
                            .w(px(56.))
                            .text_center()
                            .child(format!("{:.1}×", rate * 2.0)),
                    )
                    .child(
                        self.edit(
                            "read-faster",
                            "+",
                            Edit::Rate(engine, (rate + 0.05).min(1.0)),
                        )
                        .disabled(locked || rate >= 1.0),
                    )
                    .child(
                        self.edit("read-speed-reset", "恢复默认", Edit::Rate(engine, 0.5))
                            .ghost()
                            .disabled(locked),
                    ),
            ),
        );
        let option = |id: &'static str, text: &'static str, value: bool, change: Edit| {
            let b = self
                .edit(id, if value { "已开启" } else { "已关闭" }, change)
                .disabled(locked);
            line().child(div().text_sm().child(text)).child(if value {
                b.primary()
            } else {
                b.secondary()
            })
        };
        body.when(say, |d| {
            d.child(hint(
                "系统默认声音只显示朗读图标。选定具体音色后可显示逐句字幕。",
            ))
        })
        .when(!say, |d| {
            d.child(option(
                "captions",
                "朗读字幕",
                plan.captions,
                Edit::Captions(!plan.captions),
            ))
        })
        .child(option(
            "copy-selection",
            "无法直接取词时尝试模拟复制",
            plan.copy,
            Edit::CopySelection(!plan.copy),
        ))
        .child(option(
            "read-clipboard",
            "没有可读选区时朗读剪贴板",
            plan.clipboard,
            Edit::ReadClipboard(!plan.clipboard),
        ))
    }
}
