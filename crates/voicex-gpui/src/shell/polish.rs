use super::{
    inputs::{hint, panel, setting},
    probe, *,
};
use crate::i18n::tr;
use crate::inputs::{Action, Edit};
use crate::polish::{Answer, Change, Endpoint, Operation, Preferences, Profile, Request};
use gpui_kit::component::ThemeStyled;
use gpui_kit::{
    Entity, Task, TestSupportExt,
    base::{ElementExt, Popup},
    component::input::{InputEvent, InputState, Textarea, TextareaState},
};
use voicex_core::{
    llm::{self, LLMConfig, ReasoningChoice},
    settings::OpenAiServiceTier,
};

struct ModelMenu {
    _open: dropdown::OpenMenu,
    above: bool,
    items_height: gpui_kit::Pixels,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LoadSource {
    Background,
    ActionButton,
    ModelArrow,
}

struct Fields {
    endpoint: Endpoint,
    model: Entity<InputState>,
    extra: Entity<TextareaState>,
    search: Entity<InputState>,
    restore: bool,
    models: Vec<String>,
    scope: Option<(String, u64)>,
    access: std::collections::BTreeMap<String, bool>,
    show_other: bool,
    menu: Option<ModelMenu>,
    cursor: usize,
    scroll: ScrollHandle,
    model_anchor: std::rc::Rc<std::cell::Cell<gpui_kit::Bounds<gpui_kit::Pixels>>>,
    pending: Option<(Operation, Task<()>)>,
    feedback: Option<Result<String, String>>,
    report: Option<probe::ResultView>,
}
use voicex_core::settings::services::{Model, Task as ModelTask};
impl Fields {
    fn apply_remembered(
        &mut self,
        id: &str,
        task: Option<ModelTask>,
        memory: &[(Option<ModelTask>, Model)],
        w: &mut Window,
        cx: &mut Context<Shell>,
    ) {
        if let Some((_, m)) = memory.iter().rev().find(|(t, m)| {
            *t == task && Some(&m.account) == self.endpoint.account.as_ref() && m.model == id
        }) {
            self.restore_model(m, w, cx);
        } else {
            self.endpoint.config.reasoning = ReasoningChoice::Lowest;
            if self.endpoint.config.openai_service_tier.is_some() {
                self.endpoint.config.openai_service_tier = Some(Default::default());
            }
            self.endpoint.config.model_name = id.to_owned();
            self.extra.update(cx, |v, cx| v.set_value("", w, cx));
            self.model
                .update(cx, |m, cx| m.set_value(id.to_owned(), w, cx));
        }
    }
    fn restore_model(&mut self, m: &Model, w: &mut Window, cx: &mut Context<Shell>) {
        self.endpoint.config.reasoning = ReasoningChoice::from_setting(m.effort.as_deref());
        if m.provider == "openai" {
            self.endpoint.config.openai_service_tier = Some(m.tier)
        }
        self.endpoint.config.model_name = m.model.clone();
        self.model
            .update(cx, |v, cx| v.set_value(m.model.clone(), w, cx));
        self.extra
            .update(cx, |v, cx| v.set_value(m.extra.clone(), w, cx));
    }
    fn new(profile: &Profile, w: &mut Window, cx: &mut Context<Shell>) -> Self {
        let endpoint = &profile.endpoint;
        let config = &endpoint.config;
        let adding = endpoint.provider == "custom" && endpoint.id.is_none();
        let mut input = |placeholder: &'static str, value: &str| {
            cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder(placeholder)
                    .default_value(value.to_string())
            })
        };
        let model = input(tr("选择或输入模型 ID"), &config.model_name);
        let search = input(tr("筛选可用模型"), "");
        let extra = cx.new(|cx| {
            TextareaState::new(w, cx)
                .auto_grow(3, 6)
                .default_value(config.extra_body.clone().unwrap_or_default())
        });
        cx.subscribe_in(&extra, w, |s, i, e: &InputEvent, _, cx| {
            if matches!(e, InputEvent::PressEnter { .. }) && i.read(cx).is_composing() {
                return;
            }
            let Some(form) = s.models.current_mut() else {
                return;
            };
            if i != &form.fields.extra {
                return;
            }
            if matches!(e, InputEvent::Change) {
                form.fields.invalidate(false);
            }
            s.model_event(e, true, cx);
        })
        .detach();
        cx.subscribe_in(&model, w, |s, i, e: &InputEvent, w, cx| {
            if matches!(e, InputEvent::PressEnter { .. }) && i.read(cx).is_composing() {
                return;
            }
            let Some(form) = s.models.current_mut() else {
                return;
            };
            if *i != form.fields.model {
                return;
            }
            if matches!(e, InputEvent::Change) {
                form.fields.invalidate(false);
            }
            if matches!(e, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                let id = i.read(cx).value().trim().to_string();
                let fields = &mut form.fields;
                if !id.is_empty() && id != fields.endpoint.config.model_name {
                    let services = &s.inputs.settings.as_ref().unwrap().services;
                    fields.apply_remembered(&id, form.task, &services.memory, w, cx);
                }
            }
            s.model_event(e, false, cx);
        })
        .detach();
        cx.subscribe_in(&search, w, |s, input, e: &InputEvent, _, cx| {
            let Some(form) = s.models.current_mut() else {
                return;
            };
            let f = &mut form.fields;
            if *input != f.search || f.menu.is_none() {
                return;
            }
            match e {
                InputEvent::Change => f.highlight(0),
                InputEvent::Blur => f.menu = None,
                _ => return,
            }
            cx.notify();
        })
        .detach();
        let mut endpoint = endpoint.clone();
        if adding {
            endpoint.creation_id = Some(uuid::Uuid::new_v4().to_string());
        }
        Self {
            model,
            extra,
            search,
            endpoint,
            restore: true,
            models: vec![],
            scope: None,
            access: Default::default(),
            show_other: false,
            menu: None,
            cursor: 0,
            scroll: ScrollHandle::new(),
            model_anchor: Default::default(),
            pending: None,
            feedback: None,
            report: None,
        }
    }
    fn highlight(&mut self, index: usize) {
        self.cursor = index;
        self.scroll.scroll_to_item(index);
    }
    fn open_models(&mut self, w: &mut Window, cx: &mut Context<Shell>) {
        self.models.sort_by_key(|id| match self.access.get(id) {
            Some(true) => 0,
            None => 1,
            Some(false) => 2,
        });
        let current = self.model.read(cx).value();
        self.scroll = ScrollHandle::new();
        self.highlight(
            self.models
                .iter()
                .position(|name| name == current.as_str())
                .unwrap_or(0),
        );
        let height = dropdown::list_height(self.models.len(), w);
        let (above, space) = dropdown::adjacent(self.model_anchor.get(), w, height);
        self.menu = Some(ModelMenu {
            _open: dropdown::OpenMenu::new(w, cx, |s, _, cx| {
                if let Some(form) = s.models.current_mut() {
                    form.fields.menu = None;
                    cx.notify();
                }
            }),
            above,
            items_height: height.min(space) - px(2. * dropdown::INSET),
        });
        self.search.update(cx, |input, cx| {
            input.set_value("", w, cx);
            input.set_placeholder(
                if current.is_empty() {
                    tr("筛选可用模型").into()
                } else {
                    current
                },
                w,
                cx,
            );
            input.focus(w, cx);
        });
    }
    fn matches<'a>(&'a self, cx: &App) -> impl Iterator<Item = &'a String> + use<'a> {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let excluded = if self.show_other {
            vec![]
        } else {
            self.access
                .iter()
                .filter(|(_, yes)| !**yes)
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>()
        };
        self.models.iter().filter(move |name| {
            !excluded.contains(name) && (query.is_empty() || name.to_lowercase().contains(&query))
        })
    }
    fn invalidate(&mut self, catalog: bool) {
        // Dropping the GPUI task closes the reply channel. The worker
        // selects on that close, so even an already queued reply cannot
        // populate a replacement form.
        self.pending = None;
        self.feedback = None;
        self.report = None;
        if catalog {
            self.restore = true;
            self.models.clear();
            self.menu = None;
        }
    }
    fn config(&self, cx: &App) -> LLMConfig {
        let mut c = self.endpoint.config.clone();
        c.model_name = self.model.read(cx).value().trim().to_string();
        let extra = self.extra.read(cx).value();
        c.extra_body = (!extra.trim().is_empty()).then(|| extra.trim().to_string());
        c
    }
    fn draft(&self, cx: &App) -> Endpoint {
        let mut e = self.endpoint.clone();
        e.config = self.config(cx);
        e
    }
    fn load(
        &mut self,
        operation: Operation,
        source: LoadSource,
        bus: &Bus,
        w: &mut Window,
        cx: &mut Context<Shell>,
    ) {
        // Keep the last successful catalogue while refreshing this same account.
        // Edits to its URL, key or API mode invalidate it at the source.
        self.invalidate(false);
        if operation == Operation::Models {
            self.restore = false;
        }
        let (reply, rx) = tokio::sync::oneshot::channel();
        let request = Request {
            operation,
            endpoint: self.draft(cx),
            reply,
        };
        let _ = bus.try_send(Event::Provider(Box::new(request)));
        let field = self.model.clone();
        let task = cx.spawn_in(w, async move |shell, cx| {
            let result = rx
                .await
                .unwrap_or_else(|_| Err(tr("模型服务暂不可用").into()));
            let _ = shell.update_in(cx, |s, w, cx| {
                if let Some(form) = s
                    .models
                    .current_mut()
                    .filter(|form| form.fields.model == field)
                {
                    let f = &mut form.fields;
                    f.pending = None;
                    if matches!(&result, Ok(Answer::Probe(_) | Answer::Models(_)))
                        && let Some(scope) = &f.scope
                    {
                        let service = matches!(&result, Ok(Answer::Probe(_)))
                            .then_some(voicex_core::settings::services::Capability::Llm);
                        s.services.checks.tested(scope, service);
                    }
                    if matches!(&result, Ok(Answer::Probe(_) | Answer::Denied(_)))
                        && let Some(scope) = &f.scope
                    {
                        let id = f.model.read(cx).value().trim().to_owned();
                        let allowed = matches!(&result, Ok(Answer::Probe(_)));
                        f.access.insert(id.clone(), allowed);
                        s.services
                            .access
                            .entry(scope.clone())
                            .or_default()
                            .insert(id, allowed);
                    }
                    match result {
                        Ok(Answer::Denied(reason)) => f.report = Some(Err(reason)),
                        Ok(Answer::Cached(saved)) => {
                            f.models = saved.models;
                            if saved.refresh {
                                f.load(Operation::Models, LoadSource::Background, &s.bus, w, cx);
                            } else if saved.failed {
                                f.feedback =
                                    Some(Err(tr("上次刷新失败，请手动刷新或填写模型 ID。").into()));
                            }
                        }
                        Ok(Answer::Models(models)) if source == LoadSource::Background => {
                            f.models = models;
                        }
                        Ok(Answer::Models(models)) => {
                            f.feedback = Some(Ok(if !models.is_empty() {
                                tr_format!(
                                    "已获取 {} 个模型，可搜索选择，也可手动填写模型 ID。",
                                    "{} models found. Search or enter a model ID manually.",
                                    models.len()
                                )
                            } else {
                                tr("没有可选模型，请手动填写模型 ID").into()
                            }));
                            f.models = models;
                            if source == LoadSource::ModelArrow && !f.models.is_empty() {
                                f.open_models(w, cx);
                            }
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

pub(crate) struct Controls {
    pub(super) save: super::autosave::Draft,
    enabled: bool,
    translation: bool,
    translation_prompt: Entity<TextareaState>,
    context: bool,
    prompt: Entity<TextareaState>,
}
impl Controls {
    pub(super) fn new(p: &Preferences, w: &mut Window, cx: &mut Context<Shell>) -> Self {
        let form = Self {
            save: Default::default(),
            enabled: p.enabled,
            translation: p.translation,
            translation_prompt: cx.new(|cx| {
                TextareaState::new(w, cx)
                    .rows(5)
                    .default_value(p.translation_prompt.clone())
            }),
            context: p.context,
            prompt: cx.new(|cx| {
                TextareaState::new(w, cx)
                    .rows(5)
                    .default_value(p.prompt.clone())
            }),
        };
        for field in [&form.prompt, &form.translation_prompt] {
            cx.subscribe_in(field, w, |s, i, e: &InputEvent, _, cx| {
                if matches!(e, InputEvent::PressEnter { .. }) && i.read(cx).is_composing() {
                    return;
                }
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
    pub(super) fn change(&self, cx: &App) -> Change {
        Change {
            enabled: self.enabled,
            translation: self.translation,
            translation_prompt: self.translation_prompt.read(cx).value().to_string(),
            context: self.context,
            prompt: self.prompt.read(cx).value().to_string(),
        }
    }
}
#[derive(Default)]
pub(crate) struct Models {
    pub(super) default: Option<Form>,
    pub(crate) task: Option<Form>,
}
impl Models {
    fn current_mut(&mut self) -> Option<&mut Form> {
        self.task.as_mut().or(self.default.as_mut())
    }
}
pub(crate) struct Form {
    pub(super) save: super::autosave::Draft,
    switch_after_save: Option<(&'static str, Option<String>, Option<String>)>,
    selected: usize,
    pub(super) task: Option<ModelTask>,
    missing_account: bool,
    fields: Fields,
}

impl Form {
    fn new(p: &Preferences, w: &mut Window, cx: &mut Context<Shell>) -> Self {
        Self {
            save: Default::default(),
            switch_after_save: None,
            selected: p.selected,
            task: None,
            missing_account: false,
            fields: Fields::new(&p.profiles[p.selected], w, cx),
        }
    }
    pub(super) fn change(&self, cx: &App) -> Endpoint {
        self.fields.draft(cx)
    }
    pub(super) fn access_scope(
        &mut self,
        settings: &crate::inputs::Settings,
        panel: &super::services::Panel,
    ) {
        let f = &mut self.fields;
        let scope = f
            .endpoint
            .account
            .as_deref()
            .and_then(|id| settings.services.get(id))
            .map(|a| (a.id.clone(), a.revision));
        if f.scope != scope {
            f.access = scope
                .as_ref()
                .and_then(|k| panel.access.get(k))
                .cloned()
                .unwrap_or_default();
            f.scope = scope;
        }
    }
    pub(super) fn restore(
        &mut self,
        p: &Preferences,
        bus: &Bus,
        w: &mut Window,
        cx: &mut Context<Shell>,
    ) {
        let f = &mut self.fields;
        if !self.missing_account
            && self.save.clean()
            && f.pending.is_none()
            && std::mem::take(&mut f.restore)
        {
            let profile = &p.profiles[self.selected];
            if profile.has_key
                && !f.endpoint.forget_key
                && !profile.endpoint.config.base_url.trim().is_empty()
            {
                f.load(Operation::Restore, LoadSource::Background, bus, w, cx);
            }
        }
    }
    pub(super) fn cancel_forget(&mut self) {
        self.fields.endpoint.forget_key = false;
    }
    pub(super) fn leave(&mut self) {
        self.switch_after_save = None;
        self.fields.invalidate(true);
    }
    pub(super) fn saved(&mut self, p: &Preferences, _w: &mut Window, _cx: &mut Context<Shell>) {
        self.selected = p.selected;
        let profile = &p.profiles[p.selected];
        self.fields.endpoint = profile.endpoint.clone();
    }
    pub(super) fn incomplete(&self, p: &Preferences, cx: &App) -> bool {
        let f = &self.fields;
        !p.profiles[self.selected].has_key
            || (self.selected != p.selected && f.model.read(cx).value().trim().is_empty())
    }
}

impl Shell {
    fn model_event(&mut self, event: &InputEvent, multiline: bool, cx: &mut Context<Self>) {
        if self.inputs.page == Page::Services {
            self.editor_event(event, multiline, cx);
        } else {
            cx.notify();
        }
    }
    fn commit_model(&mut self, cx: &mut Context<Self>) {
        if self.inputs.page == Page::Services {
            self.commit_choice(cx);
        } else {
            cx.notify();
        }
    }
    pub(super) fn resume_polish_switch(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.models.current_mut() else {
            return;
        };
        if form.save.saving() {
            return;
        }
        let Some((provider, id, account)) = form.switch_after_save.take() else {
            return;
        };
        let switch = move |s: &mut Self, w: &mut Window, cx: &mut Context<Self>| {
            let prefs = &s.inputs.settings.as_ref().unwrap().polish;
            let Some((index, profile)) = prefs.profiles.iter().enumerate().find(|(_, p)| {
                p.endpoint.provider == provider
                    && p.endpoint.id == id
                    && p.endpoint.account == account
            }) else {
                return;
            };
            let form = s.models.current_mut().unwrap();
            if !form.save.clean() {
                *form = Form::new(prefs, w, cx);
            }
            form.missing_account = false;
            form.fields = Fields::new(profile, w, cx);
            if let Some(id) = profile.endpoint.account.as_ref()
                && form.task.is_some()
            {
                let services = &s.inputs.settings.as_ref().unwrap().services;
                let task = form.task;
                if let Some((_, m)) = services
                    .memory
                    .iter()
                    .rev()
                    .find(|(t, m)| *t == task && m.account == *id)
                {
                    form.fields.restore_model(m, w, cx);
                }
            }
            form.save = Default::default();
            form.selected = index;
            // Browsing an incomplete profile must not displace the working service.
            if index != prefs.selected
                && form.fields.endpoint.creation_id.is_none()
                && profile.configured()
            {
                s.commit_model(cx);
            }
            cx.notify();
        };
        if self.models.task.is_some() {
            switch(self, w, cx);
        } else {
            self.switch_or_confirm(Page::Services, w, cx, switch);
        }
    }

    fn choose_model(&mut self, id: String, w: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.models.current_mut() else {
            return;
        };
        let f = &mut form.fields;
        f.menu = None;
        cx.notify();
        if f.model.read(cx).value().as_str() != id {
            f.apply_remembered(
                &id,
                form.task,
                &self.inputs.settings.as_ref().unwrap().services.memory,
                w,
                cx,
            );
            f.invalidate(false);
            self.commit_model(cx);
        }
    }

    fn model_options(&self, f: &Fields, menu: &ModelMenu, cx: &Context<Self>) -> Div {
        let current = f.model.read(cx).value();
        let mut items = div()
            .id("model-options-scroll")
            .role(gpui_kit::Role::ListBox)
            .flex()
            .flex_col()
            .max_h(menu.items_height)
            .overflow_y_scroll()
            .track_scroll(&f.scroll);
        let mut empty = true;
        for (i, name) in f.matches(cx).enumerate() {
            empty = false;
            let id = gpui_kit::SharedString::from(name.clone());
            items = items.child(
                div()
                    .id(("model-id", i))
                    .test_support()
                    .role(gpui_kit::Role::ListBoxOption)
                    .aria_label(id.clone())
                    .aria_selected(current.as_str() == name)
                    .when(i == f.cursor, |d| d.aria_active_descendant())
                    .flex_shrink_0()
                    .cursor_pointer()
                    .child(dropdown::option(
                        dropdown::label(id.clone()),
                        i == f.cursor,
                        current.as_str() == name,
                        cx,
                    ))
                    .on_hover(cx.listener(move |s, over: &bool, _, cx| {
                        if *over
                            && let Some(form) = s.models.current_mut()
                            && form.fields.cursor != i
                        {
                            form.fields.cursor = i;
                            cx.notify();
                        }
                    }))
                    .on_click(
                        cx.listener(move |s, _, w, cx| s.choose_model(id.to_string(), w, cx)),
                    ),
            );
        }
        if empty {
            items = items.child(hint(cx, tr("无匹配项，也可以直接填写模型 ID")).p_2());
        }
        div()
            .w(px(inputs::FIELD_WIDTH))
            .popover_style(cx)
            .p(px(dropdown::INSET))
            .on_mouse_down(gpui_kit::MouseButton::Left, |_, w, _| w.prevent_default())
            .on_mouse_down_out(cx.listener(|s, e: &gpui_kit::MouseDownEvent, _, cx| {
                if let Some(form) = s.models.current_mut()
                    && !form.fields.model_anchor.get().contains(&e.position)
                {
                    form.fields.menu = None;
                    cx.notify();
                }
            }))
            .child(items)
            .vertical_scrollbar(&f.scroll)
    }

    fn model_key(&mut self, e: &gpui_kit::KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.models.current_mut() else {
            return;
        };
        let f = &mut form.fields;
        if f.menu.is_none() || f.search.read(cx).is_composing() {
            return;
        }
        match e.keystroke.key.as_str() {
            "escape" => f.menu = None,
            "up" => f.highlight(f.cursor.saturating_sub(1)),
            "down" => f.highlight((f.cursor + 1).min(f.matches(cx).count().saturating_sub(1))),
            "enter" => {
                let id = f.matches(cx).nth(f.cursor).cloned();
                if let Some(id) = id {
                    self.choose_model(id, w, cx);
                }
            }
            _ => return,
        }
        w.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }
    fn provider_section(
        &self,
        form: &Form,
        p: &Preferences,
        busy: bool,
        cx: &Context<Self>,
    ) -> Div {
        let f = &form.fields;
        let c = f.config(cx);
        let selected = &p.profiles[form.selected];
        let model_locked = busy || !selected.has_key || form.missing_account;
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
                .accessibility_label(if active {
                    if op == Operation::Probe {
                        tr("测试中 · 取消")
                    } else {
                        tr("取消刷新")
                    }
                } else {
                    title
                })
                .disabled(model_locked || (pending.is_some() && !active) || f.endpoint.forget_key)
                .on_click(cx.listener(move |s, _, w, cx| {
                    if s.inputs.page == Page::Services {
                        s.flush_form(cx);
                    }
                    if let Some(form) = s.models.current_mut() {
                        if active {
                            form.fields.invalidate(false)
                        } else {
                            form.fields
                                .load(op, LoadSource::ActionButton, &s.bus, w, cx);
                        }
                        cx.notify();
                    }
                }))
        };
        let actions = div()
            .flex()
            .items_center()
            .gap_1()
            .flex_wrap()
            .when_some(f.report.as_ref(), |d, result| {
                d.child(probe::status(result, cx))
            })
            .child(action("refresh-models", tr("刷新模型"), Operation::Models))
            .child(
                action("probe-model", tr("测试模型"), Operation::Probe)
                    .tooltip(tr("使用当前表单发送内置纠错样句，不发送听写记录")),
            );
        let registry = &self.inputs.settings.as_ref().unwrap().services;
        let slot_for = |endpoint: &Endpoint| {
            endpoint
                .selection_key()
                .map(|key| voicex_core::settings::services::llm_slot(&key))
                .unwrap_or_else(|| "custom".into())
        };
        let slot = slot_for(&f.endpoint);
        let mut choices = p
            .profiles
            .iter()
            .enumerate()
            .filter(|(_, profile)| profile.has_key)
            .map(|(i, profile)| (profile.endpoint.label().to_owned(), i))
            .collect::<Vec<_>>();
        choices.sort_by_cached_key(|(_, i)| {
            let endpoint = &p.profiles[*i].endpoint;
            let account = endpoint.account.as_deref().and_then(|id| registry.get(id));
            services::ProviderOrder::slot(&slot_for(endpoint), account)
        });
        let provider = Self::service_picker(
            "llm-provider",
            busy,
            choices
                .into_iter()
                .map(|(title, i)| (title, Some(i)))
                .collect(),
            (!form.missing_account).then_some(form.selected),
            Some(slot.clone()),
            f.endpoint.account.clone().filter(|_| !form.missing_account),
            None,
            |s, index, w, cx| {
                let Some(form) = s.models.current_mut() else {
                    return;
                };
                let Some(index) = index else { return };
                if index == form.selected && !form.missing_account {
                    form.switch_after_save = None;
                    return;
                }
                let Some(profile) = s
                    .inputs
                    .settings
                    .as_ref()
                    .and_then(|prefs| prefs.polish.profiles.get(index))
                else {
                    return;
                };
                // Selecting a provider may blur the previous node before its
                // write completes. Keep the original editor and any error.
                form.switch_after_save = Some((
                    profile.endpoint.provider,
                    profile.endpoint.id.clone(),
                    profile.endpoint.account.clone(),
                ));
                if s.inputs.page == Page::Services {
                    s.flush_form(cx);
                }
                s.resume_polish_switch(w, cx);
            },
            cx,
        );
        let mut group = div()
            .flex()
            .flex_col()
            .child(
                setting(
                    cx,
                    tr("服务提供方"),
                    tr("选择提供语言模型的连接。"),
                    form.task.is_some(),
                )
                .child(div().flex().items_center().gap_1().child(provider)),
            )
            .when(!selected.configured() && !form.save.saving(), |d| {
                let active = (form.selected != p.selected && p.configured())
                    .then(|| p.profiles[p.selected].endpoint.label());
                d.child(autosave::setup_hint(active, cx))
            })
            .when_some(f.report.as_ref().and_then(|r| r.as_ref().err()), |d, e| {
                d.child(probe::error(e, cx))
            });
        if form.missing_account {
            group =
                group.child(hint(cx, tr("连接不可用，请重新选择。")).text_color(cx.theme().danger));
        } else if !selected.has_key {
            group = group.children(self.connection_row(slot, busy, cx));
        } else if let Some(a) = f
            .endpoint
            .account
            .as_deref()
            .and_then(|id| registry.get(id))
        {
            group = group.children(self.auth_repair(a, busy, cx));
        }
        let models = dropdown::arrow_button("show-models", cx)
            .accessibility_label(if f.menu.is_some() {
                tr("收起模型列表")
            } else {
                tr("选择模型")
            })
            .disabled(
                model_locked || (pending.is_some() && f.models.is_empty()) || f.endpoint.forget_key,
            )
            .on_click(cx.listener(|s, _, w, cx| {
                if s.inputs.page == Page::Services {
                    s.flush_form(cx);
                }
                if let Some(form) = s.models.current_mut() {
                    let fields = &mut form.fields;
                    if fields.models.is_empty() {
                        fields.load(Operation::Models, LoadSource::ModelArrow, &s.bus, w, cx);
                    } else if fields.menu.is_some() {
                        fields.menu = None;
                    } else {
                        fields.open_models(w, cx);
                    }
                    cx.notify();
                }
            }));
        // Filtering never edits the saved model or moves the rows below it.
        let menu = f.menu.as_ref().filter(|_| !busy);
        let field = if menu.is_some() { &f.search } else { &f.model };
        let anchor = f.model_anchor.clone();
        let input = div()
            .w(px(inputs::FIELD_WIDTH))
            .on_prepaint(move |bounds, _, _| anchor.set(bounds))
            .child(
                inputs::input(field)
                    .id("llm-model")
                    .disabled(model_locked)
                    .suffix(models),
            );
        let picker = Popup::new("llm-model-picker", input)
            .w(px(inputs::FIELD_WIDTH))
            .offset(px(dropdown::FIELD_GAP))
            .when_some(menu, |picker, menu| {
                picker
                    .anchor(if menu.above {
                        gpui_kit::Anchor::BottomLeft
                    } else {
                        gpui_kit::Anchor::TopLeft
                    })
                    .capture_key_down(cx.listener(Self::model_key))
                    .content(
                        div()
                            .id("model-options")
                            .test_support()
                            .child(self.model_options(f, menu, cx)),
                    )
            });
        group = group.child(
            setting(
                cx,
                tr("模型名称"),
                tr("点击箭头获取或选择模型，也可以直接填写服务商提供的模型 ID。"),
                true,
            )
            .child(picker),
        );

        if f.access.values().any(|v| !*v) {
            group = group.child(
                inputs::line()
                    .child(hint(cx, tr("部分模型没有访问权限，可重新测试。")))
                    .child(
                        Button::new("denied-models")
                            .small()
                            .ghost()
                            .label(if f.show_other {
                                tr("隐藏其他模型")
                            } else {
                                tr("查看其他模型")
                            })
                            .on_click(cx.listener(|s, _, _, cx| {
                                let f = &mut s.models.current_mut().unwrap().fields;
                                f.show_other = !f.show_other;
                                cx.notify();
                            })),
                    ),
            );
        }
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
                .child(inputs::picker(
                    "llm-tier".into(),
                    inputs::FIELD_WIDTH,
                    model_locked,
                    [
                        (tr("标准").into(), OpenAiServiceTier::Default),
                        (tr("快速").into(), OpenAiServiceTier::Fast),
                    ],
                    tier,
                    |s, tier, _, cx| {
                        if let Some(form) = s.models.current_mut() {
                            form.fields.endpoint.config.openai_service_tier = Some(tier);
                            form.fields.invalidate(false);
                        }
                        s.commit_model(cx);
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
            .child(inputs::picker(
                "llm-effort".into(),
                inputs::FIELD_WIDTH,
                model_locked,
                choices,
                c.reasoning.clone(),
                |s, v, _, cx| {
                    if let Some(form) = s.models.current_mut() {
                        form.fields.endpoint.config.reasoning = v;
                        form.fields.invalidate(false);
                    }
                    s.commit_model(cx);
                },
                cx,
            )),
        );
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
                        .disabled(model_locked),
                ),
            );
        }

        let footer = if let Some(task) = form.task {
            let cancel = Button::new("cancel-task")
                .small()
                .ghost()
                .h(px(28.))
                .label(tr("取消"))
                .disabled(busy)
                .on_click(cx.listener(|s, _, _, cx| {
                    s.models.task = None;
                    cx.notify();
                }));
            let save = Button::new("save-task")
                .small()
                .primary()
                .h(px(28.))
                .px(px(12.))
                .label(tr("保存"))
                .disabled(
                    model_locked
                        || f.endpoint.account.is_none()
                        || f.model.read(cx).value().trim().is_empty(),
                )
                .on_click(cx.listener(move |s, _, _, cx| {
                    if let Some(editor) = s.models.task.as_ref().filter(|v| v.task == Some(task)) {
                        let edit = Edit::TaskModel(task, Some(Box::new(editor.change(cx))));
                        let _ = s.bus.try_send(Event::Inputs(Action::Save(edit)));
                    }
                }));
            inputs::line()
                .flex_wrap()
                .child(actions)
                .child(inputs::line().child(cancel).child(save))
        } else {
            actions.justify_end()
        };
        group.child(footer.py_2())
    }
    pub(super) fn polish_settings(
        &self,
        form: &Controls,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let busy = self.inputs.saving() || self.stage != Stage::Idle;

        let toggle = |id: &'static str,
                      label: &'static str,
                      help: &'static str,
                      enabled: bool,
                      change: fn(&mut Controls, bool)| {
            setting(cx, label, help, id == "context").child(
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
                tr("启用 AI 润色"),
                tr("识别完成后，由语言模型整理标点并修正错字。关闭后仍可单独使用翻译。"),
                form.enabled,
                |f, v| f.enabled = v,
            ))
            .child(toggle(
                "context",
                tr("包含最近输入历史"),
                tr("开启后会把近期听写记录作为纠错上下文发送给模型。"),
                form.context,
                |f, v| f.context = v,
            ))
            .child(self.task_row(ModelTask::Polish, busy, cx))
            .child(self.prompt_row(Prompt::Assistant, &form.prompt, true, busy, cx));
        let translation = panel(cx)
            .child(toggle(
                "enable-translation",
                tr("启用翻译模式"),
                self.inputs
                    .settings
                    .as_ref()
                    .unwrap()
                    .timing
                    .translation_hint(form.translation),
                form.translation,
                |f, v| f.translation = v,
            ))
            .child(self.task_row(ModelTask::Translate, busy, cx))
            .child(self.prompt_row(
                Prompt::Translation,
                &form.translation_prompt,
                true,
                busy,
                cx,
            ));
        div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(inputs::group(tr("听写润色"), controls))
            .child(inputs::group(tr("听写翻译"), translation))
    }

    pub(super) fn model_description(&self, task: Option<ModelTask>) -> String {
        let p = self.inputs.settings.as_ref().unwrap();
        let services = &p.services;
        let pinned = task.and_then(|t| services.tasks.get(&t));
        let model = pinned.unwrap_or(&p.default_model);
        if pinned.is_none() && model.account.is_empty() {
            return tr("未设置").into();
        }
        let Some(account) = services.get(&model.account).filter(|a| a.complete()) else {
            return tr("连接不可用").into();
        };
        let name = services::label(account, services);
        if self.services.checks.auth_failed(account) {
            return format!("{name} · {}", tr("上次认证失败"));
        }
        if model.model.is_empty() {
            name
        } else {
            format!("{name} · {}", model.model)
        }
    }

    pub(super) fn default_model_settings(
        &mut self,
        busy: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let settings = self.inputs.settings.as_ref().unwrap();
        let p = &settings.polish;
        let form = self
            .models
            .default
            .get_or_insert_with(|| Form::new(p, w, cx));
        form.access_scope(settings, &self.services);
        form.restore(p, &self.bus, w, cx);
        let fields = self
            .provider_section(self.models.default.as_ref().unwrap(), p, busy, cx)
            .when(!p.profiles[p.selected].configured(), |d| {
                d.child(hint(cx, tr("需要润色、翻译、整理或概要时再配置语言模型。")))
            });
        let independent = settings.services.tasks.len();
        let followers = ModelTask::ALL.len() - independent;
        let counts = tr_format!(
            "跟随默认 {followers} · 单独设置 {independent}",
            "Following default {followers} · Independent {independent}"
        );
        let usage =
            panel(cx)
                .child(hint(cx, counts).py_2())
                .children(ModelTask::ALL.into_iter().map(|task| {
                    let mode = if settings.services.tasks.contains_key(&task) {
                        tr("单独设置")
                    } else {
                        tr("跟随默认")
                    };
                    let description = format!("{} · {}", mode, self.model_description(Some(task)));
                    let enabled = match task {
                        ModelTask::Polish => p.enabled,
                        ModelTask::Translate => p.translation,
                        ModelTask::ReadTranslate => settings
                            .read
                            .modes
                            .enabled(crate::tts::reading::ReadKind::Translate),
                        ModelTask::Summary => settings
                            .read
                            .modes
                            .enabled(crate::tts::reading::ReadKind::Summary),
                        ModelTask::Preprocess => {
                            settings.read.preprocess
                                && settings
                                    .read
                                    .modes
                                    .enabled(crate::tts::reading::ReadKind::Read)
                        }
                    };
                    let name = services::task_name(task);
                    inputs::row_base(cx, true)
                        .id(("task-usage", task as usize))
                        .test_support()
                        .role(gpui_kit::Role::Button)
                        .aria_label(name)
                        .cursor_pointer()
                        .hover(|d| d.text_color(cx.theme().primary))
                        .child(
                            div()
                                .text_size(px(inputs::FONT))
                                .flex_shrink_0()
                                .child(name),
                        )
                        .child(
                            inputs::line()
                                .min_w_0()
                                .flex_1()
                                .justify_end()
                                .child(hint(cx, description).min_w_0())
                                .child(
                                    hint(cx, if enabled { tr("开") } else { tr("关") })
                                        .flex_shrink_0(),
                                )
                                .child(Icon::new(gpui_kit::assets::IconName::ChevronRight).small()),
                        )
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.follow(super::routes::Target::Task(task), w, cx);
                        }))
                }));
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(panel(cx).child(fields))
            .child(inputs::group(tr("使用情况"), usage))
    }

    pub(super) fn select_connection_model(
        &mut self,
        target: super::routes::Target,
        id: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let super::routes::Target::Task(task) = target {
            self.edit_task(task, w, cx);
        }
        let p = &self.inputs.settings.as_ref().unwrap().polish;
        let Some(profile) = p
            .profiles
            .iter()
            .find(|p| p.endpoint.account.as_deref() == Some(id))
        else {
            return;
        };
        let endpoint = &profile.endpoint;
        if let Some(form) = self.models.current_mut() {
            form.switch_after_save = Some((
                endpoint.provider,
                endpoint.id.clone(),
                endpoint.account.clone(),
            ));
            self.flush_form(cx);
            self.resume_polish_switch(w, cx);
        }
    }

    fn edit_task(&mut self, task: ModelTask, w: &mut Window, cx: &mut Context<Self>) {
        let settings = self.inputs.settings.as_ref().unwrap();
        let p = &settings.polish;
        let mut form = Form::new(p, w, cx);
        form.task = Some(task);
        if let Some(model) = settings.services.tasks.get(&task)
            && let Some((i, profile)) = p
                .profiles
                .iter()
                .enumerate()
                .find(|(_, v)| v.has_key && v.endpoint.account.as_ref() == Some(&model.account))
        {
            form.selected = i;
            form.fields = Fields::new(profile, w, cx);
            form.fields.restore_model(model, w, cx);
        } else if let Some(model) = settings.services.tasks.get(&task) {
            form.missing_account = true;
            form.fields.restore_model(model, w, cx);
        }
        self.models.task = Some(form);
        cx.notify();
    }

    pub(super) fn task_row(&self, task: ModelTask, busy: bool, cx: &Context<Self>) -> Div {
        let p = self.inputs.settings.as_ref().unwrap();
        let fixed = p.services.tasks.get(&task);
        let editor = self.models.task.as_ref().filter(|f| f.task == Some(task));
        let title = tr(match task {
            ModelTask::Polish => "润色模型",
            ModelTask::Translate | ModelTask::ReadTranslate => "翻译模型",
            ModelTask::Summary => "概要模型",
            ModelTask::Preprocess => "整理模型",
        });
        let mode = inputs::picker(
            gpui_kit::SharedString::from(format!("task-model-{}", task as usize)).into(),
            inputs::FIELD_WIDTH,
            busy || self.models.task.is_some() && editor.is_none(),
            [
                (
                    format!("{} · {}", tr("跟随默认"), self.model_description(None)),
                    false,
                ),
                (tr("单独设置").into(), true),
            ],
            fixed.is_some() || editor.is_some(),
            move |s, custom, w, cx| {
                if custom {
                    if s.models.task.is_none() {
                        s.edit_task(task, w, cx);
                    }
                } else if s
                    .inputs
                    .settings
                    .as_ref()
                    .unwrap()
                    .services
                    .tasks
                    .contains_key(&task)
                {
                    let _ = s
                        .bus
                        .try_send(Event::Inputs(Action::Save(Edit::TaskModel(task, None))));
                } else {
                    s.models.task = None;
                }
            },
            cx,
        );
        let row = div().flex().flex_col().child(
            inputs::row_base(cx, true)
                .child(
                    inputs::line()
                        .justify_start()
                        .flex_wrap()
                        .gap_1()
                        .text_size(px(inputs::FONT))
                        .font_weight(inputs::BODY_WEIGHT)
                        .child(title)
                        .when(fixed.is_none() && editor.is_none(), |d| {
                            d.child(
                                Button::new(("task-default", task as usize))
                                    .small()
                                    .ghost()
                                    .label(if p.default_model.account.is_empty() {
                                        tr("设置默认")
                                    } else {
                                        tr("更改默认")
                                    })
                                    .text_color(cx.theme().primary)
                                    .disabled(busy || self.models.task.is_some())
                                    .on_click(cx.listener(|s, _, w, cx| {
                                        s.follow(super::routes::Target::DefaultModel, w, cx)
                                    })),
                            )
                        }),
                )
                .child(mode),
        );
        if let Some(form) = editor {
            return row.child(self.provider_section(form, &p.polish, busy, cx));
        }
        if fixed.is_none() {
            return row;
        }
        row.child(
            inputs::line()
                .justify_end()
                .pb_2()
                .child(hint(cx, self.model_description(Some(task))).min_w_0())
                .child(
                    Button::new(("task-edit", task as usize))
                        .small()
                        .ghost()
                        .disabled(busy || self.models.task.is_some())
                        .label(tr("编辑"))
                        .on_click(cx.listener(move |s, _, w, cx| s.edit_task(task, w, cx))),
                ),
        )
    }
}
