use super::inputs::{group, hint, line, panel, row, section};
use super::*;
use crate::{
    hotkey,
    inputs::{Action, Edit, Shortcut},
    reading::{Engine, KINDS, Preferences},
    tts::{Detail, llm_stage::LANGUAGES, reading::ReadKind},
};

impl Shell {
    fn read_shortcut(
        &self,
        locked: bool,
        read: &Preferences,
        kind: ReadKind,
        cx: &App,
    ) -> gpui_kit::Div {
        let pane = &self.inputs;
        let which = Shortcut::Reading(kind);
        let capturing = pane.capture.is_some_and(|(_, key)| key == which);
        let binding = read.key(kind);
        let label = if capturing {
            "请按下热键…".into()
        } else {
            binding
                .map(hotkey::label)
                .unwrap_or_else(|| "未设置".into())
        };
        let active = pane.read_enabled.contains(&kind);
        let toggle = self
            .button(
                format!("enable-{}", kind.as_str()),
                if active {
                    "关闭热键"
                } else {
                    "启用热键"
                },
                move || Event::Inputs(Action::ToggleReading(kind)),
            )
            .disabled(locked || binding.is_none());
        let reset = match kind {
            ReadKind::Read => binding == Some(&hotkey::Binding::default_read_selection()),
            ReadKind::Translate => binding == Some(&hotkey::Binding::default_translate_selection()),
            ReadKind::Summary => binding.is_none(),
        };
        row(cx, kind.label(), kind != ReadKind::Read).child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .flex_wrap()
                .justify_end()
                .child(div().text_sm().text_color(cx.theme().primary).child(label))
                .child(
                    self.button(
                        format!("capture-{}", kind.as_str()),
                        if capturing { "取消" } else { "录制热键" },
                        move || Event::Inputs(Action::Capture(which)),
                    )
                    .disabled(locked && !capturing),
                )
                .child(
                    self.edit(
                        format!("reset-{}", kind.as_str()),
                        if kind == ReadKind::Summary {
                            "清除"
                        } else {
                            "恢复默认"
                        },
                        Edit::Hotkey(which, None),
                    )
                    .ghost()
                    .disabled(locked || reset),
                )
                .child(if active {
                    toggle.primary()
                } else {
                    toggle.secondary()
                }),
        )
    }

    pub(super) fn read_section(&self, locked: bool, read: &Preferences, cx: &App) -> gpui_kit::Div {
        let pane = &self.inputs;
        let shortcuts = panel(cx)
            .children(
                KINDS
                    .into_iter()
                    .map(|kind| self.read_shortcut(locked, read, kind, cx)),
            )
            .when(self.stage == Stage::Active(Source::Reading), |v| {
                v.child(self.button("stop-read", "停止朗读", || Event::Cancel))
            })
            .child(
                hint(
                    cx,
                    "切到其他应用选中文字后按热键，再按或 Esc 停止。请与正式版错开热键。",
                )
                .pb(px(10.)),
            );
        let page = div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(group("选中朗读", shortcuts));
        let mut body = section(cx);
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
                .child(div().child("引擎"))
                .child(choices.child(select(Engine::Edge, "Edge 在线"))),
        );
        let Some(engine) = read.engine else {
            return page.child(group("朗读引擎", body.child(hint(cx, "请选择朗读引擎"))));
        };
        let cloud = engine == Engine::Edge;
        if cloud {
            body = body.child(hint(
                cx,
                "Edge 会将朗读文本发送给微软。开启无选区朗读时，文本也可能来自剪贴板。",
            ));
        }
        let plan = &read.plan;
        let say = !cloud && plan.request.voice.is_none();
        let current = plan.request.voice.as_deref().unwrap_or("系统默认");
        let voice_line = |translate: bool, title: &'static str, value: &str| {
            let name = pane
                .voices
                .as_ref()
                .and_then(|list| list.iter().find(|v| v.id == value))
                .map(|v| v.name.as_str())
                .unwrap_or(value);
            let list = self
                .button(
                    if translate {
                        "translation-voices"
                    } else {
                        "list-voices"
                    },
                    if pane.loading.is_some() {
                        "加载中…"
                    } else if pane.voices_open && pane.translate_voices == translate {
                        "收起"
                    } else if cloud && pane.voices.is_none() {
                        "获取在线音色"
                    } else {
                        "选择音色"
                    },
                    move || Event::Inputs(Action::ListVoices(engine, translate)),
                )
                .disabled(locked || pane.loading.is_some());
            line()
                .child(div().text_sm().child(title))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .text_color(cx.theme().primary)
                        .child(name.to_owned()),
                )
                .child(list)
        };
        body = body
            .child(voice_line(false, "朗读音色", current))
            .child(voice_line(
                true,
                "翻译音色",
                read.voice_override.as_deref().unwrap_or("跟随朗读音色"),
            ));
        if pane.voices_open
            && let Some(voices) = &pane.voices
        {
            let translate = pane.translate_voices;
            let selected = if translate {
                read.voice_override.as_deref()
            } else {
                Some(current)
            };
            let set = |voice| {
                if translate {
                    Edit::TranslateVoice(voice)
                } else {
                    Edit::Voice(engine, voice)
                }
            };
            let buttons = voices.iter().enumerate().map(|(i, voice)| {
                let b = self
                    .edit(
                        format!("voice-{i}"),
                        format!("{} · {}", voice.name, voice.language),
                        set(voice.id.clone()),
                    )
                    .disabled(locked);
                if selected == Some(voice.id.as_str()) {
                    b.primary()
                } else {
                    b.secondary()
                }
            });
            body = body.child(
                div()
                    .id("voices")
                    .max_h(px(196.))
                    .overflow_y_scrollbar()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .when(!cloud || translate, |v| {
                        v.child(
                            self.edit(
                                "default-voice",
                                if translate {
                                    "跟随朗读音色"
                                } else {
                                    "系统默认"
                                },
                                set(String::new()),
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
        body = body.when(say, |d| {
            d.child(hint(
                cx,
                "系统默认声音只显示朗读图标。选定具体音色后可显示逐句字幕。",
            ))
        });
        let option = |id: &'static str, text: &'static str, value: bool, change: Edit| {
            let bus = self.bus.clone();
            line().min_h(px(32.)).child(text).child(
                Switch::new(id)
                    .small()
                    .checked(value)
                    .accessibility_label(text)
                    .disabled(locked)
                    .on_change(move |_, _, _| {
                        let _ = bus.try_send(Event::Inputs(Action::Save(change.clone())));
                    }),
            )
        };
        let body = body
            .when(!say || read.voice_override.is_some(), |d| {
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
            ));
        let processing=section(cx)
        .child(hint(cx, "朗读前整理、翻译和生成概要会把正文发给所选模型。开启剪贴板朗读后，正文也可能来自剪贴板。"))
        .child(hint(
            cx,
            match &read.model {
                Some(model) => format!("使用 {model} · 独立于听写润色开关"),
                None => "请在「LLM」保存模型和密钥。无需开启听写润色。".into(),
            },
        ))
        .child(option(
            "preprocess",
            "普通朗读前整理文字",
            read.preprocess,
            Edit::Preprocess(!read.preprocess),
        ))
        .child(hint(cx, "保留原意并整理格式，整理失败时直接读原文。"))
        .child(div().text_sm().child("翻译目标语言"))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .children(LANGUAGES.iter().map(|&(code, _)| {
                    let name = match code {
                        "zh-CN" => "简体中文",
                        "zh-TW" => "繁体中文",
                        "en" => "英语",
                        "ja" => "日语",
                        "ko" => "韩语",
                        "fr" => "法语",
                        "de" => "德语",
                        "es" => "西班牙语",
                        "ru" => "俄语",
                        "pt" => "葡萄牙语",
                        _ => code,
                    };
                    let b = self
                        .edit(format!("target-{code}"), name, Edit::Target(code.into()))
                        .disabled(locked);
                    if read.target == code {
                        b.primary()
                    } else {
                        b.secondary()
                    }
                })),
        )
        .child(option(
            "translate-history",
            "原文和译文保存到 Lab 历史",
            read.save_translation,
            Edit::TranslateHistory(!read.save_translation),
        ))
        .child(option(
            "translate-copy",
            "用译文替换剪贴板内容",
            read.copy_translation,
            Edit::TranslateCopy(!read.copy_translation),
        ))
        .child(
            line().child(div().text_sm().child("概要详略")).child(
                div().flex().gap_2().children(
                    [
                        (Detail::Brief, "简短"),
                        (Detail::Standard, "标准"),
                        (Detail::Detailed, "详细"),
                    ]
                    .into_iter()
                    .map(|(detail, label)| {
                        let b = self
                            .edit(format!("summary-{label}"), label, Edit::Detail(detail))
                            .disabled(locked);
                        if read.detail == detail {
                            b.primary()
                        } else {
                            b.secondary()
                        }
                    }),
                ),
            ),
        )
        .child(hint(
            cx,
            "普通短文直接朗读。长文、表格等先生成概要，生成失败时停止朗读。",
        ));
        page.child(group("朗读引擎", body))
            .child(group("朗读文本处理", processing))
    }
}
