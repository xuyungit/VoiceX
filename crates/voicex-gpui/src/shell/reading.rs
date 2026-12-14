use super::inputs::{group, hint, line, panel, section, selection, setting};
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
        let conflict = pane
            .settings
            .as_ref()
            .is_some_and(|s| read.conflicts(kind, &s.binding));
        let reset = match kind {
            ReadKind::Read => binding == Some(&hotkey::Binding::default_read_selection()),
            ReadKind::Translate => binding == Some(&hotkey::Binding::default_translate_selection()),
            ReadKind::Summary => binding.is_none(),
        };
        setting(
            cx,
            kind.label(),
            match kind {
                ReadKind::Read => "按热键朗读选中的文字，再按一次或 Esc 停止。",
                ReadKind::Translate => "翻译选中文字后，用目标语言的音色朗读。",
                ReadKind::Summary => "为较长的选中文字生成概要并朗读。",
            },
            kind != ReadKind::Read,
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .flex_wrap()
                .justify_end()
                .child(
                    div()
                        .text_size(px(inputs::FONT))
                        .text_color(cx.theme().primary)
                        .child(label),
                )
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
                .when(conflict, |row| row.child(hint(cx, "热键冲突"))),
        )
    }

    pub(super) fn read_section(
        &self,
        locked: bool,
        read: &Preferences,
        cx: &Context<Self>,
    ) -> gpui_kit::Div {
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
        let choices = [
            #[cfg(target_os = "macos")]
            ("系统语音".into(), Some(Engine::System)),
            ("Edge 在线".into(), Some(Engine::Edge)),
        ];
        let engines = selection(
            "read-engine",
            locked,
            choices,
            read.engine,
            |s, engine, _, _| {
                if let Some(engine) = engine {
                    let _ = s
                        .bus
                        .try_send(Event::Inputs(Action::Save(Edit::Provider(engine))));
                }
            },
            cx,
        );
        let mut body = panel(cx).child(
            setting(
                cx,
                "朗读引擎",
                "系统语音在本地播放。Edge 在线朗读将正文发送给微软。",
                false,
            )
            .child(engines),
        );
        let Some(engine) = read.engine else {
            return page.child(group("朗读引擎", body.child(hint(cx, "请选择朗读引擎"))));
        };
        let cloud = engine == Engine::Edge;
        let plan = &read.plan;
        let say = !cloud && plan.request.voice.is_none();
        let pickers = self.voice_pickers.as_ref().unwrap();
        let busy = locked || pane.loading.is_some();
        if cloud {
            body = body.child(
                setting(
                    cx,
                    "音色语言",
                    "只筛选普通朗读可选的音色，不会改变当前音色或翻译目标。",
                    true,
                )
                .child(pickers.language(busy)),
            );
        }
        let refresh = Button::new("refresh-voices")
            .icon(gpui_kit::component::IconName::RefreshCw)
            .small()
            .ghost()
            .disabled(busy)
            .tooltip("刷新音色列表")
            .on_click(cx.listener(|s, _, _, _| {
                let _ = s.bus.try_send(Event::Inputs(Action::RefreshVoices));
            }));
        body = body
            .child(
                setting(
                    cx,
                    "音色",
                    "可以按语言、名称或 ID 搜索。更换音色后在下一次朗读时生效。",
                    true,
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(pickers.voice(false, busy))
                        .when(cloud || pane.voice_error.is_some(), |d| d.child(refresh)),
                ),
            )
            .when(pane.loading.is_some(), |d| {
                d.child(hint(cx, "正在加载音色列表…"))
            })
            .when_some(pane.voice_error.as_ref(), |d, msg| {
                d.child(hint(cx, msg.clone()).text_color(cx.theme().danger))
            })
            .when(cloud, |d| {
                d.child(
                    hint(
                        cx,
                        "Edge 会将朗读文本发送给微软。开启无选区朗读时，文本也可能来自剪贴板。",
                    )
                    .pb_2(),
                )
            });
        let rate = plan.request.rate.unwrap_or(0.5);
        body = body.child(
            line()
                .child(inputs::label(cx, "语速", "调整当前朗读引擎的播放速度。"))
                .child(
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
        let option = |id: &'static str,
                      text: &'static str,
                      help: &'static str,
                      value: bool,
                      change: Edit| {
            let bus = self.bus.clone();
            line()
                .min_h(px(32.))
                .child(inputs::label(cx, text, help))
                .child(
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
                    "在悬浮窗中显示当前朗读的句子。",
                    plan.captions,
                    Edit::Captions(!plan.captions),
                ))
            })
            .child(option(
                "copy-selection",
                "无法直接取词时尝试模拟复制",
                "应用不支持直接读取选区时，尝试通过复制获取选中文字。",
                plan.copy,
                Edit::CopySelection(!plan.copy),
            ))
            .child(option(
                "read-clipboard",
                "没有可读选区时朗读剪贴板",
                "没有选中文字时，使用剪贴板中的文本作为朗读内容。",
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
            "普通朗读前整理文字","先使用所选大模型整理文字，再交给朗读引擎。",
            read.preprocess,
            Edit::Preprocess(!read.preprocess),
        ))
        .child(hint(cx, "保留原意并整理格式，整理失败时直接读原文。"))
        .child(setting(cx,"翻译目标语言","选中文字进行翻译朗读时使用的语言，独立于听写翻译。",true).child(selection("translate-target",locked,LANGUAGES.iter().map(|&(code,_)|{
                    let name=match code{
                        "zh-CN"=>"简体中文",
                        "zh-TW"=>"繁体中文",
                        _=>super::voices::language(code).0,
                    };
                    (name.to_owned(),code.to_owned())
                }),read.target.clone(),|s,target,_,_|{
                    let _=s.bus.try_send(Event::Inputs(Action::Save(Edit::Target(target))));
                },cx)))
        .child(setting(cx,"翻译朗读音色","可为目标语言单独选音色，留空沿用普通朗读音色。",true).child(pickers.voice(true,busy)))
        .when_some(pickers.warning.as_ref(),|d,msg|d.child(hint(cx,msg.clone())))
        .child(option(
            "translate-history",
            "原文和译文保存到 Lab 历史","保存翻译朗读的原文和译文，方便回看。",
            read.save_translation,
            Edit::TranslateHistory(!read.save_translation),
        ))
        .child(option(
            "translate-copy",
            "用译文替换剪贴板内容","翻译完成后将译文写入剪贴板，会覆盖之前复制的内容。",
            read.copy_translation,
            Edit::TranslateCopy(!read.copy_translation),
        ))
        .child(
            line().child(inputs::label(cx,"概要详略","控制概要朗读时保留的信息量。")).child(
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
