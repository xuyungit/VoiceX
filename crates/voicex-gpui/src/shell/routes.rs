//! Settings navigation carries identifiers only. A suggestion never changes a binding.
use super::{
    inputs::{hint, line, panel},
    reading::ReadingTab,
    recognition::AsrSwitch,
    services::{self, LocalEngine, Tab},
    *,
};
use crate::{
    asr::Service,
    inputs::{Action, Edit, Settings},
    tts::reading::ReadKind,
};
use gpui_kit::FocusHandle;
use voicex_core::settings::services::{Account, Task};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Recognition,
    Voice,
    DefaultModel,
    Task(Task),
}

impl Target {
    pub(super) fn reading(self) -> Option<ReadingTab> {
        match self {
            Self::Voice => Some(ReadingTab::Voice),
            Self::Task(Task::Preprocess) => Some(ReadingTab::Mode(ReadKind::Read)),
            Self::Task(Task::ReadTranslate) => Some(ReadingTab::Mode(ReadKind::Translate)),
            Self::Task(Task::Summary) => Some(ReadingTab::Mode(ReadKind::Summary)),
            _ => None,
        }
    }
}

#[derive(Clone)]
pub(super) enum Candidate {
    Cloud {
        target: Target,
        slot: String,
        id: String,
        revision: u64,
    },
    Local(LocalEngine),
    InstalledModel(crate::asr::providers::Engine, &'static str, String, String),
}

impl Candidate {
    pub(super) fn target(&self) -> Target {
        match self {
            Self::Cloud { target, .. } => *target,
            Self::InstalledModel(..) | Self::Local(LocalEngine::Recognition(_)) => {
                Target::Recognition
            }
            Self::Local(LocalEngine::Reading(_)) => Target::Voice,
        }
    }
}

struct Origin {
    page: Page,
    services: Tab,
    reading: ReadingTab,
    local: Option<LocalEngine>,
    inspected: Option<(crate::asr::providers::Engine, String)>,
    scroll: ScrollHandle,
    focus: Option<FocusHandle>,
    candidate: Option<Candidate>,
}

impl Origin {
    fn title(&self) -> &'static str {
        match self.page {
            Page::Reading => self.reading.title(),
            Page::Services => match self.services {
                Tab::Cloud => tr("云服务"),
                Tab::Local => tr("本地模型"),
                Tab::Model => tr("默认语言模型"),
            },
            _ => self.page.title(),
        }
    }
}

type Pending = Box<dyn FnOnce(&mut Shell, &mut Window, &mut Context<Shell>)>;

#[derive(Default)]
pub(super) struct Navigation {
    stack: Vec<Origin>,
    pub scroll: ScrollHandle,
    focus: Option<FocusHandle>,
    pub candidate: Option<Candidate>,
    pub pending: Option<Pending>,
    pub assigning: Option<String>,
}

pub(super) fn candidates(p: &Settings, a: &Account) -> Vec<(String, Candidate)> {
    if !a.complete() {
        return Vec::new();
    }
    let mut choices = vec![];
    let mut add = |title: String, target, slot: String| {
        choices.push((
            title,
            Candidate::Cloud {
                target,
                slot,
                id: a.id.clone(),
                revision: a.revision,
            },
        ));
    };
    for service in Service::all() {
        if a.slot == voicex_core::settings::services::BAILIAN
            && matches!(
                service,
                Service::Provider(crate::asr::providers::Engine::Fun)
            )
        {
            continue;
        }
        if let Some(slot) = crate::asr::connection_slot(service)
            && a.supports(&slot)
        {
            add(
                format!("{} · {}", tr("语音识别"), service.label()),
                Target::Recognition,
                slot,
            );
        }
    }
    for &engine in crate::reading::Engine::ALL {
        let slot = format!("tts:{}", engine.id());
        if a.supports(&slot) {
            add(
                format!("{} · {}", tr("朗读声音"), engine.label()),
                Target::Voice,
                slot,
            );
        }
    }
    if p.polish
        .profiles
        .iter()
        .any(|v| v.has_key && v.endpoint.account.as_ref() == Some(&a.id))
    {
        add(
            tr("默认语言模型").into(),
            Target::DefaultModel,
            a.slot.clone(),
        );
        for task in Task::ALL {
            add(
                services::task_name(task).into(),
                Target::Task(task),
                a.slot.clone(),
            );
        }
    }
    choices
}

impl Shell {
    pub(super) fn after_draft(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
        go: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + Clone + 'static,
    ) {
        let page = self.inputs.page;
        if self.models.task.is_some()
            || self.expanded_prompt.as_ref().is_some_and(|v| v.changed(cx))
        {
            self.confirm_discard(tr("修改未保存。").into(), w, cx, move |s, w, cx| {
                if s.inputs.page == page {
                    s.models.task = None;
                    s.expanded_prompt = None;
                    s.after_draft(w, cx, go.clone());
                }
            });
            return;
        }
        self.flush_form(cx);
        if let Some(draft) = self.draft_mut(page) {
            if draft.saving() {
                self.services.nav.pending = Some(Box::new(go));
                return;
            }
            if !draft.clean() {
                self.switch_or_confirm(page, w, cx, move |s, w, cx| {
                    *s.draft_mut(page).unwrap() = Default::default();
                    s.leave_form(page);
                    go(s, w, cx);
                });
                return;
            }
        }
        go(self, w, cx);
    }

    pub(super) fn remember(&mut self, w: &Window, cx: &App) {
        let nav = &mut self.services.nav;
        nav.stack.push(Origin {
            page: self.inputs.page,
            services: self.services.tab,
            reading: self.services.reading_tab,
            local: self.services.local_engine,
            inspected: self
                .services
                .library
                .asr
                .as_ref()
                .and_then(|(e, state)| state.inspected().map(|id| (*e, id))),
            scroll: std::mem::take(&mut nav.scroll),
            focus: w.focused(cx),
            candidate: nav.candidate.take(),
        });
        nav.assigning = None;
    }

    fn go_page(&mut self, page: Page) {
        self.expanded_prompt = None;
        if page != self.inputs.page {
            let _ = self.bus.try_send(Event::Inputs(Action::Navigate(page)));
        } else if page == Page::Reading
            && self.services.reading_tab.needs_voices()
            && self.inputs.voices.is_none()
            && self.inputs.loading.is_none()
        {
            let _ = self.bus.try_send(Event::Inputs(Action::LoadVoices));
        }
    }

    pub(super) fn back(&mut self) {
        let Some(from) = self.services.nav.stack.pop() else {
            return;
        };
        self.services.tab = from.services;
        self.services.reading_tab = from.reading;
        self.services.local_engine = from.local;
        if from.page == Page::Services
            && from.services == Tab::Local
            && let Some((engine, id)) = from.inspected
        {
            self.services.library.asr = Some((
                engine,
                super::recognition::local_models::Session::resume(id),
            ));
            self.services.library.requested = false;
        }
        self.services.nav.scroll = from.scroll;
        self.services.nav.focus = from.focus;
        self.services.nav.candidate = from.candidate;
        self.services.nav.assigning = None;
        self.go_page(from.page);
    }

    pub(super) fn change_reading_tab(
        &mut self,
        tab: ReadingTab,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.after_draft(w, cx, move |s, _, cx| {
            s.services.nav.candidate = None;
            let load = !s.services.reading_tab.needs_voices();
            s.services.reading_tab = tab;
            s.services.nav.scroll = ScrollHandle::new();
            s.models.task = None;
            s.expanded_prompt = None;
            if load {
                s.go_page(Page::Reading);
            }
            cx.notify();
        });
    }

    pub(super) fn follow(&mut self, target: Target, w: &mut Window, cx: &mut Context<Self>) {
        self.route(target, None, w, cx);
    }

    pub(super) fn suggest(&mut self, candidate: Candidate, w: &mut Window, cx: &mut Context<Self>) {
        self.route(candidate.target(), Some(candidate), w, cx);
    }

    fn route(
        &mut self,
        target: Target,
        candidate: Option<Candidate>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.after_draft(w, cx, move |s, w, cx| {
            s.remember(w, cx);
            let page = if let Some(tab) = target.reading() {
                s.services.reading_tab = tab;
                Page::Reading
            } else {
                match target {
                    Target::Recognition => Page::Recognition,
                    Target::DefaultModel => {
                        s.services.tab = Tab::Model;
                        Page::Services
                    }
                    Target::Task(_) => Page::Polish,
                    Target::Voice => unreachable!(),
                }
            };
            if candidate.is_none()
                && matches!(target, Target::Task(Task::Translate | Task::Preprocess))
            {
                s.services.nav.scroll.scroll_to_bottom();
            }
            s.services.nav.candidate = candidate.clone();
            s.go_page(page);
            cx.notify();
        });
    }

    pub(super) fn route_bar(
        &mut self,
        locked: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if let Some(focus) = self.services.nav.focus.take() {
            w.on_next_frame(move |w, cx| w.focus(&focus, cx));
        }
        if self.services.editor.is_some()
            && self.inputs.page == Page::Services
            && self.services.tab == Tab::Cloud
        {
            return None;
        }
        let mut bar = div().flex().flex_col().gap_2();
        if let Some(from) = self.services.nav.stack.last() {
            bar = bar.child(
                line().justify_start().child(
                    Button::new("return-settings")
                        .small()
                        .ghost()
                        .icon(gpui_kit::assets::IconName::ChevronLeft)
                        .label(format!("{}{}", tr("返回 "), from.title()))
                        .disabled(self.inputs.saving())
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.after_draft(w, cx, |s, _, cx| {
                                s.back();
                                cx.notify();
                            })
                        })),
                ),
            );
        } else if self.services.nav.candidate.is_none() {
            return None;
        }
        let Some(choice) = self.services.nav.candidate.clone() else {
            return Some(bar);
        };
        let p = self.inputs.settings.as_ref()?;
        let active = match choice.target() {
            Target::Recognition => self.recognition_description(),
            Target::Voice => p
                .services
                .bound(&format!("tts:{}", p.read.engine.map_or("", |e| e.id())))
                .map(|a| services::label(a, &p.services))
                .unwrap_or_else(|| p.read.engine.map_or(tr("未连接"), |e| e.label()).into()),
            Target::DefaultModel => self.model_description(None),
            Target::Task(t) => self.model_description(Some(t)),
        };
        let (name, usable, label) = match &choice {
            Candidate::InstalledModel(engine, _, _, label) => (
                format!("{} · {}", engine.label(), label),
                true,
                tr("使用此模型"),
            ),
            Candidate::Local(LocalEngine::Recognition(e)) => {
                (e.label().to_owned(), true, tr("选择模型"))
            }
            Candidate::Local(LocalEngine::Reading(e)) => {
                (e.label().to_owned(), true, tr("选择声音"))
            }
            Candidate::Cloud { id, revision, .. } => {
                let a = p.services.get(id);
                (
                    a.map(|a| services::label(a, &p.services))
                        .unwrap_or_else(|| tr("连接不可用").into()),
                    a.is_some_and(|a| a.revision == *revision && a.complete()),
                    tr("使用此连接"),
                )
            }
        };
        Some(
            bar.child(
                panel(cx)
                    .py_2()
                    .gap_1()
                    .child(hint(cx, format!("{} · {}", tr("当前仍使用"), active)))
                    .child(
                        line()
                            .flex_wrap()
                            .child(div().flex_1().min_w_0().text_size(px(13.)).child(name))
                            .child(
                                line()
                                    .child(
                                        Button::new("cancel-candidate")
                                            .small()
                                            .ghost()
                                            .label(tr("取消"))
                                            .on_click(cx.listener(|s, _, _, cx| {
                                                s.services.nav.candidate = None;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("apply-candidate")
                                            .small()
                                            .primary()
                                            .label(label)
                                            .disabled(locked || !usable)
                                            .on_click(cx.listener(move |s, _, w, cx| {
                                                s.apply_candidate(choice.clone(), w, cx)
                                            })),
                                    ),
                            ),
                    ),
            ),
        )
    }

    fn apply_candidate(&mut self, choice: Candidate, w: &mut Window, cx: &mut Context<Self>) {
        match choice {
            Candidate::Cloud {
                target, slot, id, ..
            } => match target {
                Target::Recognition => self.switch_asr(AsrSwitch::Connection(slot, id), w, cx),
                Target::Voice => self.switch_speech(Edit::Bind(slot, id), w, cx),
                Target::DefaultModel | Target::Task(_) => {
                    self.select_connection_model(target, &id, w, cx)
                }
            },
            Candidate::InstalledModel(engine, key, id, _) => {
                self.switch_asr(AsrSwitch::Installed(engine, key, id), w, cx)
            }
            Candidate::Local(LocalEngine::Recognition(engine)) => {
                self.switch_asr(AsrSwitch::Service(Service::Provider(engine)), w, cx)
            }
            Candidate::Local(LocalEngine::Reading(engine)) => {
                self.switch_speech(Edit::Provider(engine), w, cx)
            }
        }
        self.services.nav.candidate = None;
        if self.models.task.is_some() {
            self.services.nav.scroll.scroll_to_bottom();
        }
        cx.notify();
    }
}
