//! One disclosure at a time. The preview never replaces the editable template.
use super::{
    inputs::{hint, line, row_base},
    *,
};
use crate::{i18n::locale, tts::summary};
use gpui_kit::{
    Entity,
    component::{
        IconName,
        input::{InputEvent, Textarea, TextareaState},
    },
};
use voicex_core::settings::{default_prompt, is_builtin_prompt};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Prompt {
    Assistant,
    Translation,
    Summary,
    Translate,
    Preprocess,
}

pub(super) struct Expanded {
    kind: Prompt,
    draft: Entity<TextareaState>,
    source: Entity<TextareaState>,
    preview: bool,
    undo: Option<String>,
}

impl Expanded {
    pub(super) fn changed(&self, cx: &App) -> bool {
        self.draft.read(cx).value() != self.source.read(cx).value()
    }
}

impl Prompt {
    fn labels(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Assistant => (
                "assistant",
                tr("润色提示词"),
                tr("用于整理听写结果，保留原意并修正识别错误。"),
            ),
            Self::Translation => (
                "translation",
                tr("翻译提示词"),
                tr("用于双击热键触发的翻译听写。"),
            ),
            Self::Summary => (
                "summary",
                tr("概要提示词"),
                tr(
                    "保留 {{DETAIL}} 可按详略程度调整篇幅。概要语言会自动加入提示词，可在预览中查看。",
                ),
            ),
            Self::Translate => (
                "ttsTranslate",
                tr("翻译朗读提示词"),
                tr("使用 {{TARGET_LANGUAGE}} 和 {{SOURCE_LANGUAGE}} 引用目标语言和原文语言。"),
            ),
            Self::Preprocess => (
                "ttsPreprocess",
                tr("朗读前整理提示词"),
                tr("开启朗读前整理后，使用此提示词整理原文。"),
            ),
        }
    }
}

impl Shell {
    pub(super) fn prompt_row(
        &self,
        kind: Prompt,
        field: &Entity<TextareaState>,
        divider: bool,
        locked: bool,
        cx: &Context<Self>,
    ) -> Div {
        let (key, label, help) = kind.labels();
        let expanded = self.expanded_prompt.as_ref().filter(|p| p.kind == kind);
        let source = field.clone();
        let field = expanded.map(|p| &p.draft).unwrap_or(field);
        let value = field.read(cx).value();
        let summary = kind == Prompt::Summary;
        let problem = crate::reading::prompt_error(&value, summary);
        let is_default = if summary {
            value.as_ref() == summary::default_template(locale())
        } else {
            is_builtin_prompt(key, &value)
        };
        let status = if problem.is_some() {
            tr("待修正")
        } else if is_default {
            tr("默认")
        } else {
            tr("已自定义")
        };
        let initial = source.clone();
        let heading = row_base(cx, divider).child(
            Button::new(key)
                .ghost()
                .w_full()
                .accessibility_label(label)
                .on_click(cx.listener(move |s, _, w, cx| {
                    s.flush_form(cx);
                    s.expanded_prompt = match &s.expanded_prompt {
                        Some(p) if p.kind == kind => None,
                        _ => Some(Expanded {
                            kind,
                            source: initial.clone(),
                            draft: {
                                let value = initial.read(cx).value().to_string();
                                let draft = cx.new(|cx| {
                                    TextareaState::new(w, cx).rows(9).default_value(value)
                                });
                                cx.subscribe_in(&draft, w, |_, _, _: &InputEvent, _, cx| {
                                    cx.notify()
                                })
                                .detach();
                                draft
                            },
                            preview: false,
                            undo: None,
                        }),
                    };
                    cx.notify();
                }))
                .child(
                    line()
                        .w_full()
                        .text_size(px(inputs::FONT))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    Icon::new(if expanded.is_some() {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    })
                                    .xsmall(),
                                )
                                .child(label),
                        )
                        .child(
                            hint(cx, status)
                                .when(problem.is_some(), |d| d.text_color(cx.theme().danger)),
                        ),
                ),
        );
        let row = div().flex().flex_col().flex_shrink_0().child(heading);
        let Some(expanded) = expanded else { return row };
        let preview = expanded.preview;
        let undo = expanded.undo.is_some() && is_default;
        let mut content = div().flex().flex_col().gap_2().pb(px(10.)).child(
            line().child(hint(cx, help).flex_1()).when(summary, |d| {
                d.child(
                    Button::new("summary-preview")
                        .small()
                        .ghost()
                        .label(if preview {
                            tr("编辑")
                        } else {
                            tr("预览实际提示词")
                        })
                        .disabled(problem.is_some())
                        .on_click(cx.listener(|s, _, _, cx| {
                            if let Some(p) = &mut s.expanded_prompt {
                                p.preview = !p.preview;
                            }
                            cx.notify();
                        })),
                )
            }),
        );
        if summary && preview {
            let read = &self.inputs.settings.as_ref().unwrap().read;
            if let Ok(text) =
                summary::render_template(locale(), &value, read.detail, &read.summary_language)
            {
                content = content.child(
                    div()
                        .id("summary-preview-text")
                        .h(px(250.))
                        .p_2()
                        .bg(cx.theme().background)
                        .rounded_md()
                        .overflow_y_scrollbar()
                        .child(text),
                );
            }
        } else {
            content = content.child(
                Textarea::new(field)
                    .h(px(250.))
                    .text_size(px(inputs::FONT))
                    .disabled(locked),
            );
        }
        if summary && !value.contains(summary::DETAIL) && problem.is_none() {
            content = content.child(hint(cx, tr("由自定义提示词决定")));
        }
        let marker_field = field.clone();
        let reset_field = field.clone();
        row.child(
            content.child(
                line()
                    .child(hint(cx, problem.unwrap_or_default()).text_color(cx.theme().danger))
                    .when(
                        summary && !preview && !value.contains(summary::DETAIL),
                        |d| {
                            d.child(
                                Button::new("summary-insert-detail")
                                    .small()
                                    .ghost()
                                    .label(tr("插入详略设置"))
                                    .disabled(locked)
                                    .on_click(move |_, w, cx| {
                                        marker_field.update(cx, |f, cx| {
                                            f.replace(summary::DETAIL, w, cx);
                                            f.focus(w, cx);
                                        });
                                    }),
                            )
                        },
                    )
                    .child(
                        Button::new("prompt-reset")
                            .small()
                            .ghost()
                            .label(if undo {
                                tr("撤销恢复")
                            } else {
                                tr("恢复默认")
                            })
                            .disabled(locked || (is_default && problem.is_none() && !undo))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                let Some(p) = &mut s.expanded_prompt else {
                                    return;
                                };
                                p.preview = false;
                                let text = if undo {
                                    let Some(previous) = p.undo.take() else {
                                        return;
                                    };
                                    previous
                                } else {
                                    p.undo = Some(reset_field.read(cx).value().to_string());
                                    if summary {
                                        summary::default_template(locale())
                                    } else {
                                        default_prompt(key, locale())
                                    }
                                    .to_owned()
                                };
                                reset_field.update(cx, |f, cx| f.set_value(text, w, cx));
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("prompt-cancel")
                            .small()
                            .ghost()
                            .label(tr("取消"))
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.expanded_prompt = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("prompt-save")
                            .small()
                            .label(tr("保存"))
                            .disabled(locked || problem.is_some())
                            .on_click(cx.listener(move |s, _, w, cx| {
                                let Some(editor) = s.expanded_prompt.take() else {
                                    return;
                                };
                                let value = editor.draft.read(cx).value().to_string();
                                if source.read(cx).value().as_ref() != value {
                                    source.update(cx, |f, cx| f.set_value(value, w, cx));
                                    s.commit_choice(cx);
                                }
                                cx.notify();
                            })),
                    ),
            ),
        )
    }
}
