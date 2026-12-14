use super::{
    inputs::{hint, panel, selection, setting},
    probe, *,
};
use crate::i18n::tr;
use crate::inputs::{Action, Edit};
use crate::polish::{Answer, Change, Endpoint, Operation, Preferences, Profile, Request};
use gpui_kit::component::{WindowExt, button::ButtonVariant};
use gpui_kit::{
    Entity, Task,
    component::input::{InputEvent, InputState, Textarea, TextareaState},
};
use voicex_core::{
    llm::{self, LLMApiMode, LLMConfig, ReasoningChoice},
    settings::{AppSettings, OpenAiServiceTier},
};

struct Fields {
    endpoint: Endpoint,
    model: Entity<InputState>,
    url: Entity<InputState>,
    key: Secret,
    name: Entity<InputState>,
    extra: Entity<TextareaState>,
    search: Entity<InputState>,
    models: Vec<String>,
    expanded: bool,
    pending: Option<(Operation, Task<()>)>,
    feedback: Option<Result<String, String>>,
    report: Option<probe::ResultView>,
}
impl Fields {
    fn new(profile: &Profile, w: &mut Window, cx: &mut Context<Shell>) -> Self {
        let endpoint = &profile.endpoint;
        let config = &endpoint.config;
        let adding = endpoint.provider == "custom" && endpoint.id.is_none();
        let key = Secret::new(profile.has_key, w, cx);
        let mut input = |placeholder: &'static str, value: &str| {
            cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder(placeholder)
                    .default_value(value.to_string())
            })
        };
        let name = input(
            tr("自定义服务名称"),
            if adding { "" } else { &endpoint.name },
        );
        let url = input("https://example.com/v1", &config.base_url);
        let model = input(tr("选择或输入模型 ID"), &config.model_name);
        let search = input(tr("筛选可用模型"), "");
        let extra = cx.new(|cx| {
            TextareaState::new(w, cx)
                .auto_grow(3, 6)
                .default_value(config.extra_body.clone().unwrap_or_default())
        });
        cx.subscribe_in(&extra, w, |s, i, e: &InputEvent, _, cx| {
            if s.inputs.page != Page::Polish {
                return;
            }
            let Some(form) = &mut s.polish_form else {
                return;
            };
            if i != &form.fields.extra {
                return;
            }
            if matches!(e, InputEvent::Change) {
                form.fields.invalidate(false);
            }
            s.editor_event(e, true, cx);
        })
        .detach();
        for field in [&key.field, &url, &model, &name] {
            cx.subscribe_in(field, w, |s, i, e: &InputEvent, w, cx| {
                if s.inputs.page != Page::Polish {
                    return;
                }
                let Some(form) = &mut s.polish_form else {
                    return;
                };
                let f = &mut form.fields;
                if ![&f.key.field, &f.url, &f.model, &f.name].contains(&i) {
                    return;
                }
                if matches!(e, InputEvent::Change) {
                    f.invalidate(*i == f.url || *i == f.key.field);
                    if *i == f.url {
                        let profile =
                            &s.inputs.settings.as_ref().unwrap().polish.profiles[form.selected];
                        let same = i.read(cx).value().trim().trim_end_matches('/')
                            == profile.endpoint.config.base_url.trim_end_matches('/');
                        f.key.reset(profile.has_key && same, w, cx);
                    }
                }
                s.editor_event(e, false, cx);
            })
            .detach();
        }
        cx.subscribe_in(&search, w, |_, _, e: &InputEvent, _, cx| {
            if matches!(e, InputEvent::Change) {
                cx.notify()
            }
        })
        .detach();
        let mut endpoint = endpoint.clone();
        if adding {
            endpoint.creation_id = Some(uuid::Uuid::new_v4().to_string());
        }
        Self {
            model,
            url,
            key,
            name,
            extra,
            search,
            endpoint,
            models: vec![],
            expanded: false,
            pending: None,
            feedback: None,
            report: None,
        }
    }
    fn invalidate(&mut self, catalog: bool) {
        // Dropping the GPUI task closes the reply channel. The worker
        // selects on that close, so even an already queued reply cannot
        // populate a replacement form.
        self.pending = None;
        self.feedback = None;
        self.report = None;
        if catalog {
            self.models.clear();
            self.expanded = false;
        }
    }
    fn config(&self, cx: &App) -> LLMConfig {
        let mut c = self.endpoint.config.clone();
        c.model_name = self.model.read(cx).value().trim().to_string();
        c.base_url = self.url.read(cx).value().trim().to_string();
        let extra = self.extra.read(cx).value();
        c.extra_body = (!extra.trim().is_empty()).then(|| extra.trim().to_string());
        c
    }
    fn draft(&self, cx: &App) -> Endpoint {
        let mut e = self.endpoint.clone();
        e.config = self.config(cx);
        e.config.api_key = self.key.draft(cx);
        e.name = self.name.read(cx).value().to_string();
        e
    }
    fn load(&mut self, operation: Operation, bus: &Bus, cx: &mut Context<Shell>) {
        // Keep the last successful catalogue while refreshing this same account.
        // Edits to its URL, key or API mode invalidate it at the source.
        self.invalidate(false);
        let (reply, rx) = tokio::sync::oneshot::channel();
        let request = Request {
            operation,
            endpoint: self.draft(cx),
            reply,
        };
        let _ = bus.try_send(Event::Provider(Box::new(request)));
        let task = cx.spawn(async move |shell, cx| {
            let result = rx
                .await
                .unwrap_or_else(|_| Err(tr("模型服务暂不可用").into()));
            let _ = shell.update(cx, |s, cx| {
                if let Some(form) = &mut s.polish_form {
                    let f = &mut form.fields;
                    f.pending = None;
                    match result {
                        Ok(Answer::Models(models)) => {
                            f.expanded = !models.is_empty();
                            f.feedback = Some(Ok(if f.expanded {
                                tr_format!(
                                    "已获取 {} 个模型，可搜索选择，也可手动填写模型 ID。",
                                    "{} models found. Search or enter a model ID manually.",
                                    models.len()
                                )
                            } else {
                                tr("没有可选模型，请手动填写模型 ID").into()
                            }));
                            f.models = models;
                        }
                        Ok(Answer::Probe(result)) => {
                            f.report = Some(Ok(probe::Report::model(*result)))
                        }
                        Err(reason) if operation == Operation::Probe => {
                            f.report = Some(Err(reason))
                        }
                        Err(reason) => f.feedback = Some(Err(reason)),
                    }
                    cx.notify();
                }
            });
        });
        self.pending = Some((operation, task));
        cx.notify();
    }
}

pub(crate) struct Form {
    pub(super) save: super::autosave::Draft,
    confirm_forget: bool,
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
    pub(super) fn new(p: &Preferences, w: &mut Window, cx: &mut Context<Shell>) -> Self {
        let form = Self {
            save: Default::default(),
            confirm_forget: false,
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
        };
        for field in [&form.prompt, &form.translation_prompt] {
            cx.subscribe_in(field, w, |s, i, e: &InputEvent, _, cx| {
                if s.inputs.page == Page::Polish
                    && s.polish_form
                        .as_ref()
                        .is_some_and(|f| *i == f.prompt || *i == f.translation_prompt)
                {
                    s.editor_event(e, true, cx);
                }
            })
            .detach();
        }
        form
    }
    pub(super) fn hide_keys(&self, w: &mut Window, cx: &mut App) {
        self.fields.key.hide(w, cx);
    }
    pub(super) fn leave(&mut self) {
        self.confirm_forget = false;
        self.fields.invalidate(true);
    }
    pub(super) fn saved(&mut self, p: &Preferences, w: &mut Window, cx: &mut Context<Shell>) {
        self.selected = p.selected;
        self.enabled = p.enabled;
        self.translation = p.translation;
        let profile = &p.profiles[p.selected];
        self.fields.endpoint = profile.endpoint.clone();
        self.fields.key.reset(profile.has_key, w, cx);
    }
    pub(super) fn change(&self, cx: &App) -> Change {
        Change {
            endpoint: self.fields.draft(cx),
            enabled: self.enabled && !self.fields.endpoint.forget_key,
            translation: self.translation && !self.fields.endpoint.forget_key,
            translation_prompt: self.translation_prompt.read(cx).value().to_string(),
            context: self.context,
            prompt: self.prompt.read(cx).value().to_string(),
        }
    }
}
fn line() -> gpui_kit::Div {
    div().w_full().flex().items_center().gap_2()
}
impl Shell {
    fn model_options(&self, f: &Fields, busy: bool, cx: &mut Context<Self>) -> Div {
        let query = f.search.read(cx).value().trim().to_lowercase();
        let current = f.model.read(cx).value();
        let mut items = div()
            .flex()
            .flex_col()
            .max_h(px(175.))
            .overflow_y_scrollbar();
        let mut count = 0;
        for (i, name) in f
            .models
            .iter()
            .enumerate()
            .filter(|(_, name)| query.is_empty() || name.to_lowercase().contains(&query))
        {
            let id = name.clone();
            count += 1;
            items = items.child(
                div()
                    .id(("model-id", i))
                    .when(current.as_str() == name, |d| {
                        d.bg(cx.theme().primary.opacity(0.12))
                            .text_color(cx.theme().primary)
                    })
                    .px_2()
                    .py_1()
                    .text_size(px(inputs::FONT))
                    .cursor_pointer()
                    .hover(|style| style.bg(cx.theme().primary.opacity(0.1)))
                    .child(name.clone())
                    .when(!busy, |d| {
                        d.on_click(cx.listener(move |s, _, w, cx| {
                            if let Some(form) = &mut s.polish_form {
                                let f = &mut form.fields;
                                f.model.update(cx, |m, cx| m.set_value(id.clone(), w, cx));
                                f.search.update(cx, |m, cx| m.set_value("", w, cx));
                                f.expanded = false;
                                f.invalidate(false);
                                s.commit_choice(cx);
                            }
                        }))
                    }),
            );
        }
        if count == 0 {
            items = items.child(hint(cx, tr("无匹配项，也可以直接填写模型 ID")));
        }
        div()
            .flex()
            .flex_col()
            .gap_1()
            .pb_2()
            .child(super::inputs::input(&f.search).disabled(busy))
            .child(items)
    }
    fn confirm_delete_node(
        &mut self,
        id: &str,
        name: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.flush_form(cx);
        let shell = cx.entity().downgrade();
        let id = id.to_owned();
        let message = tr_format!(
            "删除节点「{name}」？此操作不可撤销。",
            "Delete “{name}”? This cannot be undone."
        );
        w.open_alert_dialog(cx, move |dialog, _, _| {
            let id = id.clone();
            let shell = shell.clone();
            dialog
                .confirm()
                .title(tr("删除此节点"))
                .description(message.clone())
                .ok_variant(ButtonVariant::Danger)
                .ok_text(tr("删除"))
                .cancel_text(tr("取消"))
                .on_ok(move |_, _, cx| {
                    let _ =
                        shell.update(cx, |s, cx| {
                            if let Some(form) = &mut s.polish_form
                                && form.fields.endpoint.id.as_ref() == Some(&id)
                                && s.inputs.page == Page::Polish
                            {
                                form.fields.invalidate(true);
                                let _ = s.bus.try_send(Event::Inputs(Action::Save(
                                    Edit::DeleteCustom(id.clone()),
                                )));
                                cx.notify();
                            }
                        });
                    true
                })
        });
    }

    fn provider_section(
        &self,
        form: &Form,
        p: &Preferences,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let f = &form.fields;
        let c = f.config(cx);
        let selected = &p.profiles[form.selected];
        let custom = f.endpoint.provider == "custom";
        let pending = f.pending.as_ref().map(|(op, _)| *op);
        let action = |id: &'static str, title: &'static str, op: Operation| {
            let active = pending == Some(op);
            let button = if op == Operation::Probe {
                probe::action(id, title, active, cx)
            } else {
                Button::new(id).small().ghost().child(
                    div().text_size(px(inputs::FONT)).child(if active {
                        tr("取消刷新")
                    } else {
                        title
                    }),
                )
            };
            button
                .disabled(busy || (pending.is_some() && !active) || f.endpoint.forget_key)
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.flush_form(cx);
                    if let Some(form) = &mut s.polish_form {
                        if active {
                            form.fields.invalidate(false)
                        } else {
                            form.fields.load(op, &s.bus, cx);
                        }
                        cx.notify();
                    }
                }))
        };
        let header = super::inputs::line()
            .flex_wrap()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr("服务提供方")),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .flex_wrap()
                    .when_some(f.report.as_ref(), |d, result| {
                        d.child(probe::status(result, cx))
                    })
                    .child(action("refresh-models", tr("刷新模型"), Operation::Models))
                    .child(
                        action("probe-model", tr("测试连接"), Operation::Probe)
                            .tooltip(tr("使用当前表单发送内置纠错样句，不发送听写记录")),
                    ),
            );
        let delete = f.endpoint.id.as_ref().filter(|_| custom);
        let provider = inputs::selection_sized(
            "llm-provider".into(),
            if delete.is_some() {
                inputs::FIELD_WIDTH - 32.
            } else {
                inputs::FIELD_WIDTH
            },
            busy,
            p.profiles
                .iter()
                .enumerate()
                .map(|(i, profile)| {
                    (
                        if profile.endpoint.provider == "custom" && profile.endpoint.id.is_some() {
                            profile.endpoint.name.clone()
                        } else {
                            tr(&profile.endpoint.name).to_owned()
                        },
                        i,
                    )
                })
                .collect::<Vec<_>>(),
            form.selected,
            |s, index, w, cx| {
                s.flush_form(cx);
                if let Some(form) = &mut s.polish_form
                    && index != form.selected
                {
                    form.hide_keys(w, cx);
                    form.fields = Fields::new(
                        &s.inputs.settings.as_ref().unwrap().polish.profiles[index],
                        w,
                        cx,
                    );
                    form.selected = index;
                    form.confirm_forget = false;
                }
            },
            cx,
        );
        let field = |input: &Entity<InputState>| {
            div()
                .w(px(inputs::FIELD_WIDTH))
                .min_w_0()
                .child(super::inputs::input(input).disabled(busy))
        };
        let mut group = panel(cx)
            .child(
                setting(
                    cx,
                    tr("服务提供方"),
                    tr("选择用于纠错、翻译和朗读文本处理的模型服务。设置会自动保存。"),
                    false,
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(provider)
                        .when_some(delete, |d, id| {
                            let id = id.clone();
                            let name = selected.endpoint.name.clone();
                            d.child(
                                Button::new("delete-llm-node")
                                    .ghost()
                                    .compact()
                                    .size(px(28.))
                                    .icon(Icon::default().data(icons::TRASH).small())
                                    .accessibility_label(tr("删除此节点"))
                                    .tooltip(tr("删除此节点"))
                                    .disabled(busy)
                                    .on_click(cx.listener(move |s, _, w, cx| {
                                        s.confirm_delete_node(&id, &name, w, cx)
                                    })),
                            )
                        }),
                ),
            )
            .when_some(f.report.as_ref().and_then(|r| r.as_ref().err()), |d, e| {
                d.child(probe::error(e, cx))
            });
        if custom {
            let modes = [
                ("Chat Completions".into(), LLMApiMode::ChatCompletions),
                ("Responses".into(), LLMApiMode::Responses),
                ("Gemini".into(), LLMApiMode::Gemini),
            ];
            group = group
                .child(
                    setting(
                        cx,
                        tr("节点名称"),
                        tr("在服务列表中区分多个自定义服务，仅保存在本机。"),
                        true,
                    )
                    .child(field(&f.name)),
                )
                .child(
                    setting(
                        cx,
                        tr("API 类型"),
                        tr("选择与当前服务地址兼容的请求协议。"),
                        true,
                    )
                    .child(selection(
                        "llm-mode",
                        busy,
                        modes,
                        c.api_mode.clone(),
                        |s, mode, _, _| {
                            if let Some(form) = &mut s.polish_form {
                                form.fields.endpoint.config.api_mode = mode;
                                form.fields.invalidate(true);
                            }
                        },
                        cx,
                    )),
                );
        }
        if f.endpoint.provider != "gemini" {
            group = group.child(
                setting(
                    cx,
                    "Base URL",
                    tr("模型服务的 API 根地址。改到其他地址后需要重新输入密钥。"),
                    true,
                )
                .child(field(&f.url)),
            );
        }
        let forget = f.endpoint.forget_key;
        group = group.child(
            setting(
                cx,
                "API Key",
                tr("服务商提供的访问凭证。已保存时留空保留原值。"),
                true,
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .w(px(inputs::FIELD_WIDTH))
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(f.key.input(
                        "llm-key",
                        SecretKey::Llm(f.endpoint.provider, f.endpoint.id.clone()),
                        busy || forget,
                        cx,
                    )))
                    .when(selected.has_key, |d| {
                        d.child(
                            Button::new("forget")
                                .small()
                                .ghost()
                                .label(if form.confirm_forget {
                                    tr("确认清除")
                                } else {
                                    tr("清除密钥")
                                })
                                .disabled(busy || forget)
                                .on_click(cx.listener(|s, _, _, cx| {
                                    if let Some(form) = &mut s.polish_form {
                                        if form.confirm_forget {
                                            form.confirm_forget = false;
                                            form.fields.endpoint.forget_key = true;
                                            form.fields.invalidate(true);
                                            form.enabled = false;
                                            form.translation = false;
                                            s.commit_choice(cx);
                                        } else {
                                            form.confirm_forget = true;
                                        }
                                        cx.notify();
                                    }
                                })),
                        )
                    }),
            ),
        );
        if form.confirm_forget {
            group = group.child(
                super::inputs::line()
                    .child(hint(cx, tr("清除密钥会同时关闭 AI 纠错和翻译模式。")))
                    .child(
                        Button::new("cancel-forget")
                            .ghost()
                            .small()
                            .label(tr("取消"))
                            .on_click(cx.listener(|s, _, _, cx| {
                                if let Some(f) = &mut s.polish_form {
                                    f.confirm_forget = false;
                                    cx.notify();
                                }
                            })),
                    )
                    .pb_2(),
            );
        } else if selected.has_key
            && c.base_url.trim_end_matches('/') != f.endpoint.config.base_url.trim_end_matches('/')
        {
            group = group.child(hint(cx, tr("地址已更改，原密钥不会沿用。请重新填写。")).pb_2());
        }
        let models = Button::new("show-models")
            .ghost()
            .compact()
            .size(px(20.))
            .accessibility_label(if f.expanded {
                tr("收起模型列表")
            } else {
                tr("选择模型")
            })
            .icon(Icon::new(gpui_kit::component::IconName::ChevronDown).small())
            .disabled(busy || pending.is_some() || f.endpoint.forget_key)
            .on_click(cx.listener(|s, _, _, cx| {
                s.flush_form(cx);
                if let Some(form) = &mut s.polish_form {
                    let fields = &mut form.fields;
                    if fields.models.is_empty() {
                        fields.load(Operation::Models, &s.bus, cx);
                    } else {
                        fields.expanded = !fields.expanded;
                    }
                    cx.notify();
                }
            }));
        group = group.child(
            setting(
                cx,
                tr("模型名称"),
                tr("点击箭头获取或选择模型，也可以直接填写服务商提供的模型 ID。"),
                true,
            )
            .child(
                div()
                    .w(px(inputs::FIELD_WIDTH))
                    .child(super::inputs::input(&f.model).disabled(busy).suffix(models)),
            ),
        );
        if c.model_name.chars().count() > 35 {
            group = group.child(hint(cx, c.model_name.clone()).pb_2());
        }
        if let Some(result) = &f.feedback {
            group = group.child(
                match result {
                    Ok(msg) => hint(cx, msg.clone()),
                    Err(err) => hint(cx, err.clone()).text_color(cx.theme().danger),
                }
                .pb_2(),
            );
        }
        if f.expanded {
            group = group.child(self.model_options(f, busy, cx));
        }
        if let Some(tier) = c.openai_service_tier
            && llm::is_official_openai_base_url(&c.base_url)
        {
            group = group.child(
                setting(
                    cx,
                    tr("服务档位"),
                    tr("选择服务端的处理优先级。不同等级可能影响响应时间和费用。"),
                    true,
                )
                .child(selection(
                    "llm-tier",
                    busy,
                    [
                        (tr("标准").into(), OpenAiServiceTier::Default),
                        (tr("快速").into(), OpenAiServiceTier::Fast),
                    ],
                    tier,
                    |s, tier, _, _| {
                        if let Some(form) = &mut s.polish_form {
                            form.fields.endpoint.config.openai_service_tier = Some(tier);
                            form.fields.invalidate(false);
                        }
                    },
                    cx,
                )),
            );
        }
        let mut choices = vec![
            (tr("自动（最低）").into(), ReasoningChoice::Lowest),
            (tr("服务端默认").into(), ReasoningChoice::ServerDefault),
        ];
        for effort in llm::supported_efforts(&c) {
            choices.push((effort.to_string(), ReasoningChoice::Effort(effort.into())));
        }
        if let ReasoningChoice::Effort(saved) = &c.reasoning
            && !choices.iter().any(|(_, v)| *v == c.reasoning)
        {
            choices.push((saved.clone(), c.reasoning.clone()));
        }
        group = group.child(
            setting(
                cx,
                tr("推理强度"),
                tr("控制模型用于思考的计算量。具体选项取决于模型和服务商。"),
                true,
            )
            .child(selection(
                "llm-effort",
                busy,
                choices,
                c.reasoning.clone(),
                |s, v, _, _| {
                    if let Some(form) = &mut s.polish_form {
                        form.fields.endpoint.config.reasoning = v;
                        form.fields.invalidate(false);
                    }
                },
                cx,
            )),
        );
        let plan = llm::reasoning_plan(&c);
        let preview = if !plan.fields.is_empty() {
            tr_format!(
                "推理参数  {}",
                "Reasoning parameters  {}",
                serde_json::Value::Object(plan.fields)
            )
        } else if plan.source == llm::ReasoningSource::Unknown {
            tr("未识别此模型的推理参数，使用服务端默认值").into()
        } else {
            tr("不添加推理参数").into()
        };
        group = group.child(hint(cx, preview).pb_2());
        if custom {
            group = group.child(
                setting(
                    cx,
                    tr("额外请求参数"),
                    tr("填写 JSON 对象。参数会合并到模型请求中，可能覆盖默认字段。"),
                    true,
                )
                .flex_col()
                .items_start()
                .gap_2()
                .child(
                    Textarea::new(&f.extra)
                        .w_full()
                        .text_size(px(inputs::FONT))
                        .disabled(busy),
                ),
            );
        }
        group = group.child(
            hint(
                cx,
                tr("密钥明文保存在 Lab 本机库中。离开输入框时自动保存。"),
            )
            .py_2(),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .flex_shrink_0()
            .child(header)
            .child(group)
    }

    pub(super) fn polish_settings(
        &self,
        form: &Form,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let busy = self.inputs.saving() || self.stage != Stage::Idle;
        let custom = form.fields.endpoint.provider == "custom";
        let prefs = self.inputs.settings.as_ref().unwrap();

        let toggle = |id: &'static str,
                      label: &'static str,
                      help: &'static str,
                      enabled: bool,
                      change: fn(&mut Form, bool)| {
            setting(cx, label, help, id != "enable-polish").child(
                Switch::new(id)
                    .accessibility_label(label)
                    .small()
                    .checked(enabled)
                    .disabled(busy)
                    .on_change(cx.listener(move |s, checked: &bool, _, cx| {
                        if let Some(form) = &mut s.polish_form {
                            change(form, *checked);
                            s.commit_choice(cx);
                        }
                    })),
            )
        };
        let controls = super::inputs::panel(cx)
            .child(toggle(
                "enable-polish",
                tr("启用 AI 纠错"),
                tr("对识别结果整理标点并修正错字。关闭后仍可单独使用翻译。"),
                form.enabled,
                |f, v| f.enabled = v,
            ))
            .child(toggle(
                "context",
                tr("包含最近输入历史"),
                tr("开启后会把近期 Lab 听写记录作为纠错上下文发送给模型。"),
                form.context,
                |f, v| f.context = v,
            ))
            .child(toggle(
                "enable-translation",
                tr("启用翻译模式"),
                tr("开启后可双击听写热键将语音翻译为英文。"),
                form.translation,
                |f, v| f.translation = v,
            ))
            .child(
                super::inputs::hint(
                    cx,
                    tr_format!(
                        "{}超过 {} 个字符才纠错。开启历史后，最多附带 {} 条 Lab 记录。", "{} Only correct text over {} characters. Include up to {} recent Lab entries if history is enabled.",
                        prefs.timing.translation_hint(form.translation),
                        voicex_core::llm::MIN_CORRECTION_CHARS,
                        voicex_core::llm::LLM_HISTORY_LIMIT
                    ),
                )
                .pb(px(10.)),
            );
        let content = self.provider_section(form, &prefs.polish, busy, cx);
        let prompts = super::inputs::section(cx)
            .child(
                line()
                    .justify_between()
                    .child(
                        div().flex().items_center().gap_2().children(
                            [
                                ("assistant-prompt", tr("Assistant 提示词"), false),
                                ("translate-prompt", tr("翻译提示词"), true),
                            ]
                            .into_iter()
                            .map(|(id, title, translation)| {
                                div()
                                    .border_b_2()
                                    .border_color(if form.editing_translation == translation {
                                        cx.theme().primary
                                    } else {
                                        cx.theme().group_box
                                    })
                                    .child(
                                        Button::new(id)
                                            .ghost()
                                            .child(
                                                div()
                                                    .when(
                                                        form.editing_translation == translation,
                                                        |d| d.text_color(cx.theme().primary),
                                                    )
                                                    .child(title),
                                            )
                                            .disabled(busy)
                                            .on_click(cx.listener(move |s, _, _, cx| {
                                                s.flush_form(cx);
                                                if let Some(f) = &mut s.polish_form {
                                                    f.editing_translation = translation;
                                                    cx.notify();
                                                }
                                            })),
                                    )
                            }),
                        ),
                    )
                    .child(
                        Button::new("reset-prompt")
                            .label(tr("重置当前标签"))
                            .ghost()
                            .disabled(busy)
                            .on_click(cx.listener(|s, _, w, cx| {
                                if let Some(f) = &s.polish_form {
                                    let mut default = AppSettings {
                                        ui_language: crate::i18n::locale().into(),
                                        ..Default::default()
                                    };
                                    default.localize_default_prompts();
                                    let (field, value) = if f.editing_translation {
                                        (&f.translation_prompt, default.translation_prompt_template)
                                    } else {
                                        (&f.prompt, default.llm_prompt_template)
                                    };
                                    field.update(cx, |p, cx| p.set_value(value, w, cx));
                                    s.commit_choice(cx);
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
                .text_size(px(inputs::FONT))
                .h(px(if custom { 137. } else { 207. }))
                .disabled(busy),
            );
        div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(super::inputs::group(tr("AI 纠错"), controls))
            .child(content)
            .child(super::inputs::group(tr("提示词"), prompts))
    }
}
