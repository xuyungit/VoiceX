use super::*;
use crate::{
    inputs::{Action, Edit},
    polish::{Change, PROVIDERS, Preferences, Profile},
};
use gpui_kit::{
    Entity,
    component::input::{Input, InputState, Textarea, TextareaState},
};
use voicex_core::{llm::LLMApiMode, settings::AppSettings};

struct Fields {
    model: Entity<InputState>,
    url: Entity<InputState>,
    key: Entity<InputState>,
    mode: LLMApiMode,
    forget_key: bool,
}
impl Fields {
    fn new(profile: &Profile, w: &mut Window, cx: &mut Context<Shell>) -> Self {
        let placeholder = if profile.has_key {
            "已保存 · 留空不更改"
        } else {
            "输入 API Key"
        };
        Self {
            model: cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder("模型 ID")
                    .default_value(profile.model.clone())
            }),
            url: cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder("https://example.com/v1")
                    .default_value(profile.url.clone())
            }),
            key: cx.new(|cx| InputState::new(w, cx).placeholder(placeholder).masked(true)),
            mode: profile.mode.clone(),
            forget_key: false,
        }
    }
}

pub(crate) struct Form {
    selected: usize,
    enabled: bool,
    translation: bool,
    editing_translation: bool,
    translation_prompt: Entity<TextareaState>,
    context: bool,
    fields: Fields,
    prompt: Entity<TextareaState>,
}
impl Form {
    fn new(p: &Preferences, w: &mut Window, cx: &mut Context<Shell>) -> Self {
        Self {
            selected: p.selected,
            enabled: p.enabled,
            translation: p.translation,
            editing_translation: !p.enabled && p.translation,
            translation_prompt: cx.new(|cx| {
                TextareaState::new(w, cx)
                    .rows(5)
                    .default_value(p.translation_prompt.clone())
            }),
            context: p.context,
            fields: Fields::new(&p.profiles[p.selected], w, cx),
            prompt: cx.new(|cx| {
                TextareaState::new(w, cx)
                    .rows(5)
                    .default_value(p.prompt.clone())
            }),
        }
    }
    fn change(&self, cx: &Context<Shell>) -> Change {
        Change {
            selected: self.selected,
            enabled: self.enabled,
            translation: self.translation,
            translation_prompt: self.translation_prompt.read(cx).value().to_string(),
            context: self.context,
            url: self.fields.url.read(cx).value().to_string(),
            model: self.fields.model.read(cx).value().to_string(),
            mode: self.fields.mode.clone(),
            key: self.fields.key.read(cx).value().to_string(),
            forget_key: self.fields.forget_key,
            prompt: self.prompt.read(cx).value().to_string(),
        }
    }
}
fn line() -> gpui_kit::Div {
    div().w_full().flex().items_center().gap_2()
}
fn label(name: &'static str) -> gpui_kit::Div {
    div()
        .w(px(84.))
        .flex_shrink_0()
        .text_sm()
        .text_color(rgb(0xb4c1d6))
        .child(name)
}
fn choice(id: &'static str, title: &'static str, selected: bool) -> Button {
    Button::new(id)
        .label(title)
        .map(|b| if selected { b.primary() } else { b.secondary() })
}
impl Shell {
    pub(super) fn polish_button(&self, cx: &mut Context<Self>) -> Button {
        let enabled = self.inputs.model_configured();
        choice("polish", "润色与翻译", enabled)
            .disabled(
                self.stage != Stage::Idle
                    || self.inputs.blocked()
                    || self.inputs.settings.is_none(),
            )
            .on_click(cx.listener(|s, _, w, cx| {
                if let Some(p) = &s.inputs.settings {
                    s.polish_form = Some(Form::new(&p.polish, w, cx));
                    s.status = "仅保存到 Lab 独立数据库，API Key 在本机以明文存储。".into();
                    cx.notify();
                }
            }))
    }
    pub(super) fn polish_settings(
        &self,
        form: &Form,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let busy = self.inputs.saving || self.stage != Stage::Idle;
        let custom = PROVIDERS[form.selected].0 == "custom";
        let prefs = self.inputs.settings.as_ref().unwrap();
        let profile = &prefs.polish.profiles[form.selected];
        let header = line()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        Button::new("back")
                            .label("‹ 返回听写")
                            .ghost()
                            .disabled(self.inputs.saving)
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.polish_form = None;
                                s.status = "已返回听写，未修改设置".into();
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .text_xl()
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .child("润色与翻译"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        choice(
                            "enable-polish",
                            if form.enabled {
                                "润色已启用"
                            } else {
                                "启用润色"
                            },
                            form.enabled,
                        )
                        .disabled(busy)
                        .on_click(cx.listener(|s, _, _, cx| {
                            if let Some(f) = &mut s.polish_form {
                                f.enabled = !f.enabled;
                                cx.notify();
                            }
                        })),
                    )
                    .child(
                        choice(
                            "enable-translation",
                            if form.translation {
                                "翻译已启用"
                            } else {
                                "启用翻译"
                            },
                            form.translation,
                        )
                        .disabled(busy)
                        .on_click(cx.listener(|s, _, _, cx| {
                            if let Some(f) = &mut s.polish_form {
                                f.translation = !f.translation;
                                cx.notify();
                            }
                        })),
                    ),
            );
        let providers = PROVIDERS.iter().enumerate().map(|(index, &(id, title))| {
            choice(id, title, form.selected == index)
                .disabled(busy)
                .on_click(cx.listener(move |s, _, w, cx| {
                    if let Some(f) = &mut s.polish_form
                        && f.selected != index
                    {
                        let prefs = &s.inputs.settings.as_ref().unwrap().polish;
                        f.fields = Fields::new(&prefs.profiles[index], w, cx);
                        f.selected = index;
                        cx.notify();
                    }
                }))
        });
        let fields = &form.fields;
        let content = div()
            .flex()
            .flex_col()
            .gap_3()
            .flex_shrink_0()
            .p_4()
            .rounded_xl()
            .bg(rgb(0x202835))
            .border_1()
            .border_color(rgb(0x303e53))
            .child(
                line()
                    .flex_wrap()
                    .child(label("服务商"))
                    .children(providers),
            )
            .when(custom, |d| {
                let modes = [
                    ("Chat", LLMApiMode::ChatCompletions),
                    ("Responses", LLMApiMode::Responses),
                    ("Gemini", LLMApiMode::Gemini),
                ];
                d.child(
                    line()
                        .child(label("接口协议"))
                        .children(modes.into_iter().map(|(name, mode)| {
                            choice(name, name, mode == fields.mode)
                                .disabled(busy)
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    if let Some(f) = &mut s.polish_form {
                                        f.fields.mode = mode.clone();
                                        cx.notify();
                                    }
                                }))
                        })),
                )
                .child(
                    line().child(label("服务地址")).child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&fields.url).disabled(busy)),
                    ),
                )
            })
            .child(
                line().child(label("模型 ID")).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&fields.model).disabled(busy)),
                ),
            )
            .child(
                line()
                    .child(label("API Key"))
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&fields.key)
                                .mask_toggle()
                                .disabled(fields.forget_key || busy),
                        ),
                    )
                    .when(profile.has_key, |d| {
                        d.child(
                            Button::new("forget")
                                .label(if fields.forget_key {
                                    "撤销清除"
                                } else {
                                    "清除密钥"
                                })
                                .ghost()
                                .disabled(busy)
                                .on_click(cx.listener(|s, _, _, cx| {
                                    if let Some(f) = &mut s.polish_form {
                                        f.fields.forget_key = !f.fields.forget_key;
                                        if f.fields.forget_key {
                                            f.enabled = false;
                                            f.translation = false;
                                        }
                                        cx.notify();
                                    }
                                })),
                        )
                    }),
            )
            .child(
                line()
                    .child(label("最近听写"))
                    .child(
                        choice(
                            "context",
                            if form.context {
                                "提供上下文"
                            } else {
                                "不提供"
                            },
                            form.context,
                        )
                        .disabled(busy)
                        .on_click(cx.listener(|s, _, _, cx| {
                            if let Some(f) = &mut s.polish_form {
                                f.context = !f.context;
                                cx.notify();
                            }
                        })),
                    )
                    .child(div().text_xs().text_color(rgb(0xa5b4cd)).child(format!(
                        "仅润色使用，最多附带 {} 条 Lab 历史。",
                        voicex_core::llm::LLM_HISTORY_LIMIT
                    ))),
            )
            .child(
                line()
                    .justify_between()
                    .child(
                        div().flex().items_center().gap_2().children(
                            [
                                ("assistant-prompt", "润色提示词", false),
                                ("translate-prompt", "翻译提示词", true),
                            ]
                            .into_iter()
                            .map(|(id, title, translation)| {
                                choice(id, title, form.editing_translation == translation)
                                    .disabled(busy)
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        if let Some(f) = &mut s.polish_form {
                                            f.editing_translation = translation;
                                            cx.notify();
                                        }
                                    }))
                            }),
                        ),
                    )
                    .child(
                        Button::new("reset-prompt")
                            .label("恢复默认")
                            .ghost()
                            .disabled(busy)
                            .on_click(cx.listener(|s, _, w, cx| {
                                if let Some(f) = &s.polish_form {
                                    let default = AppSettings::default();
                                    let (field, value) = if f.editing_translation {
                                        (&f.translation_prompt, default.translation_prompt_template)
                                    } else {
                                        (&f.prompt, default.llm_prompt_template)
                                    };
                                    field.update(cx, |p, cx| p.set_value(value, w, cx));
                                }
                            })),
                    ),
            )
            .child(
                Textarea::new(if form.editing_translation {
                    &form.translation_prompt
                } else {
                    &form.prompt
                })
                .h(px(if custom { 137. } else { 207. }))
                .disabled(busy),
            );
        let save = Button::new("save-polish")
            .label("保存设置")
            .primary()
            .disabled(busy)
            .on_click(cx.listener(|s, _, _, cx| {
                if let Some(f) = &s.polish_form {
                    let change = f.change(cx);
                    let _ = s
                        .bus
                        .try_send(Event::Inputs(Action::Save(Edit::Polish(Box::new(change)))));
                }
            }));
        div()
            .size_full()
            .p_5()
            .flex()
            .flex_col()
            .gap_3()
            .bg(rgb(0x17191e))
            .text_color(rgb(0xe8edf5))
            .child(header)
            .child(div().text_sm().text_color(rgb(0xb5c9e9)).child(format!(
                "{}润色处理超过 {} 个字符的听写和导入结果。仅向润色服务发送文字。",
                prefs.timing.translation_hint(form.translation),
                voicex_core::llm::MIN_CORRECTION_CHARS
            )))
            .child(
                div()
                    .id("polish-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(content),
            )
            .child(
                line()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .flex_1()
                            .text_color(rgb(0xaccfff))
                            .child(self.status.clone()),
                    )
                    .child(save),
            )
    }
}
