mod edits;
mod retention;
mod scroller;
mod tools;
use super::inputs::{hint, line};
use super::*;
use crate::i18n::tr;
use crate::library::{Filter, PAGE, Reply, Request};
use chrono::{DateTime, Datelike, Local};
use gpui_kit::{
    Entity, Focusable, HighlightStyle, StyledText,
    component::{
        IconName, WindowExt,
        input::{Input, InputEvent, InputState, Textarea, TextareaState},
    },
};
use scroller::HistoryScroller;
use voicex_core::storage::{
    AppUsageRange, AppUsageStat, HISTORY_MODE_TRANSLATE_PREFIX, HISTORY_MODE_TRANSLATE_READ,
    HistoryRecordType as Kind, history_search::SearchReaders,
};

const TYPES: [(&str, Kind); 5] = [
    ("全部记录", Kind::All),
    ("听写", Kind::Dictation),
    ("翻译听写", Kind::Translation),
    ("翻译朗读", Kind::TranslateRead),
    ("识别失败", Kind::Failed),
];

pub enum View {
    Tracking(bool),
    EditTab(bool),
    MoreEdits(u64),
    ReloadEdits,
    Kind(Kind),
    App(Option<String>),
    More(u64),
    Overview(bool),
    Metric(usize),
    Mode(usize),
    Range(AppUsageRange),
    Sort(usize),
    Model(usize),
}

struct Draft {
    id: String,
    parents: Vec<String>,
    text: Entity<TextareaState>,
    original: String,
    initial: String,
    preview: Option<crate::changes::Comparison>,
    pending: Option<gpui_kit::Task<()>>,
    saving: bool,
    error: Option<String>,
}

pub(super) struct Browser {
    edits: edits::State,
    readers: Option<SearchReaders>,
    apps: Vec<AppUsageStat>,
    input: Option<Entity<InputState>>,
    filter: Filter,
    displayed: String,
    details: detail::Dialogs,
    player: crate::history_playback::Player,
    rows: Vec<HistoryRecord>,
    scroller: HistoryScroller,
    keystrokes_bound: bool,
    draft: Option<Draft>,
    total: Option<u32>,
    loading: Option<usize>,
    generation: u64,
    more: bool,
    reset_scroll: bool,
    error: Option<String>,
}

impl Browser {
    pub(super) fn active(&self) -> bool {
        self.player.active() || self.draft.is_some()
    }
    pub fn new() -> Self {
        Self {
            edits: edits::State::new(),
            readers: None,
            input: None,
            apps: Vec::new(),
            filter: Filter::default(),
            displayed: String::new(),
            details: Default::default(),
            player: Default::default(),
            rows: Vec::new(),
            scroller: HistoryScroller::new(px(92.)),
            keystrokes_bound: false,
            draft: None,
            total: None,
            loading: None,
            generation: 0,
            more: false,
            reset_scroll: true,
            error: None,
        }
    }

    fn search(&mut self, bus: &Bus, reset: bool, debounce: bool) {
        let Some(readers) = &self.readers else { return };
        self.generation = readers.begin();
        self.total = None;
        self.loading = Some(0);
        self.error = None;
        self.reset_scroll = reset;
        let limit = if reset {
            PAGE
        } else {
            self.rows.len().max(PAGE)
        };
        self.filter
            .load(readers, self.generation, 0, limit, debounce, bus.clone());
    }

    fn next(&mut self, id: u64, bus: &Bus) {
        if id != self.generation || !self.more || self.loading.is_some() || self.error.is_some() {
            return;
        }
        if let Some(readers) = &self.readers {
            self.loading = Some(self.rows.len());
            self.filter
                .load(readers, id, self.rows.len(), PAGE, false, bus.clone());
        }
    }

    fn accept(&mut self, limit: usize, result: Result<Vec<HistoryRecord>, String>) {
        let Some(offset) = self.loading.take() else {
            return;
        };
        let mut rows = match result {
            Ok(rows) => rows,
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        self.more = rows.len() > limit;
        rows.truncate(limit);
        if offset == 0 {
            self.displayed = voicex_core::storage::history_keywords(&self.filter.query).join(" ");
            let mut anchor = self.scroller.logical_scroll_top();
            let top = self.rows.get(anchor.item_ix).map(|row| &row.id);
            if !self.reset_scroll
                && let Some(index) = top.and_then(|id| rows.iter().position(|row| &row.id == id))
            {
                anchor.item_ix = index;
            }
            self.rows = rows;
            self.scroller
                .reset(self.rows.len() + usize::from(self.more));
            if !self.reset_scroll && !self.rows.is_empty() {
                anchor.item_ix = anchor.item_ix.min(self.rows.len() - 1);
                self.scroller.scroll_to(anchor);
            }
            self.reset_scroll = false;
        } else {
            self.rows.extend(rows);
            self.scroller.splice(
                offset..self.scroller.item_count(),
                self.rows.len() - offset + usize::from(self.more),
            );
        }
    }
}

impl Shell {
    pub fn stop_playback(&mut self, id: Option<&str>) {
        if id.is_none_or(|id| self.browser.player.owns(id)) {
            self.browser.player.stop();
        }
    }

    pub(crate) fn localize_search(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = &self.browser.input {
            input.update(cx, |state, cx| {
                state.set_placeholder(tr("搜索历史，空格分隔多个关键词"), w, cx)
            });
        }
    }
    pub fn library_navigation(&mut self) {
        if self.inputs.page != Page::History {
            self.stop_playback(None);
        }
        if let Some(reader) = &self.browser.readers {
            self.browser.generation = reader.begin();
            self.browser.loading = None;
        }
        if self.inputs.page == Page::History {
            if self.browser.edits.open {
                self.browser.edits.load(&self.bus, false);
            } else {
                let _ = self.bus.try_send(Event::Query(Request::Open));
            }
        } else {
            self.refresh_library();
        }
    }

    pub fn refresh_detail(&self, cx: &mut App) {
        self.browser.details.refresh(cx);
    }
    pub fn observation_changed(&mut self, cx: &mut Context<Self>) {
        if self.inputs.page == Page::Input {
            cx.notify();
        }
    }
    pub fn refresh_library(&mut self) {
        if self.inputs.page == Page::History {
            self.confirm_delete = None;
            if self.browser.edits.open {
                self.browser.edits.load(&self.bus, false);
                return;
            }
            self.browser
                .search(&self.bus, self.browser.reset_scroll, false);
        } else if self.inputs.page == Page::Overview && self.overview_view.open {
            let _ = self.bus.try_send(Event::Query(Request::Stats(
                self.overview_view.range,
                self.overview_scope(),
            )));
        }
    }

    pub fn library_reply(&mut self, reply: Reply, cx: &mut Context<Self>) {
        let b = &mut self.browser;
        match reply {
            Reply::Folder(result) => match result {
                Ok(path) => cx.open_with_system(&path),
                Err(error) => b.error = Some(error),
            },
            Reply::Tracking(result) => {
                if matches!(result, Ok(false)) && b.edits.open {
                    b.draft = None;
                }
                b.edits.tracking(result);
            }
            Reply::Comparisons(key, offset, result) => b.edits.accept(key, offset, result),
            Reply::Discarded(result) => {
                b.edits.deleting = false;
                self.confirm_delete = None;
                if let Err(e) = result {
                    b.edits.error = Some(e);
                }
            }
            Reply::Detail(key, result) => b.details.loaded(key, result, cx),
            Reply::Recording(token, path) => b.player.loaded(token, path, &self.bus),
            Reply::PlaybackEnded(token, result) => b.player.ended(token, result),
            Reply::Opened(result) if self.inputs.page == Page::History => match result {
                Ok((readers, apps)) => {
                    b.readers.get_or_insert(readers);
                    b.apps = apps;
                    b.search(&self.bus, false, false);
                }
                Err(reason) => b.error = Some(reason),
            },
            Reply::Count(id, result) if b.generation == id => match result {
                Ok(total) => b.total = Some(total),
                Err(reason) => b.error = Some(reason),
            },
            Reply::Rows(id, limit, result) if b.generation == id => b.accept(limit, result),
            Reply::Edited(id, result) => {
                if let Some(draft) = &mut b.draft
                    && draft.id == id
                {
                    match result {
                        Ok(()) => {
                            b.draft = None;
                            b.scroller.remeasure();
                            b.edits.scroller.remeasure();
                        }
                        Err(reason) => {
                            draft.saving = false;
                            draft.error = Some(reason);
                        }
                    }
                }
            }
            Reply::Stats(range, scope, result)
                if self.overview_view.range == range && self.overview_scope() == scope =>
            {
                self.overview_view.data = Some(result);
            }
            _ => return,
        }
        cx.notify();
    }

    pub fn change_view(&mut self, view: View, cx: &mut Context<Self>) {
        use View::*;
        match view {
            Tracking(enabled) => {
                let state = &mut self.browser.edits;
                if state.saving || state.enabled.is_none() {
                    return;
                }
                state.saving = true;
                let _ = self.bus.try_send(Event::Query(Request::Tracking(enabled)));
            }
            EditTab(open) => {
                if self.browser.draft.is_some()
                    || self.browser.edits.deleting
                    || self.browser.edits.open == open
                {
                    return;
                }
                self.confirm_delete = None;
                self.stop_playback(None);
                self.browser.edits.open = open;
                self.library_navigation();
            }
            MoreEdits(key) => {
                let e = &mut self.browser.edits;
                if e.open && e.key == key && e.more && !e.loading {
                    e.load(&self.bus, true);
                }
            }
            ReloadEdits => self.browser.edits.load(&self.bus, false),
            Kind(kind) => {
                self.browser.filter.kind = kind;
                self.new_search(false);
            }
            App(app) => {
                self.browser.filter.app = app;
                self.new_search(false);
            }
            More(id) => {
                self.browser.next(id, &self.bus);
                return;
            }
            Overview(open) => {
                self.overview_view.open = open;
                self.refresh_library();
            }
            Metric(i) => self.overview_view.metric = i,
            Mode(i) => self.overview_view.mode = i,
            Sort(i) => self.overview_view.sort = i,
            Model(i) => self.overview_view.model = i,
            Range(range) => {
                self.overview_view.range = range;
                self.overview_view.data = None;
                self.refresh_library();
            }
        }
        cx.notify();
    }

    fn new_search(&mut self, debounce: bool) {
        self.confirm_delete = None;
        self.browser.draft = None;
        self.browser.search(&self.bus, true, debounce);
    }

    pub(super) fn scroll_history_to_top(&self, window: &mut Window, cx: &Context<Self>) {
        let view_id = cx.entity_id();
        if self.browser.edits.open {
            self.browser
                .edits
                .scroller
                .scroll_to_top(view_id, window, cx);
        } else {
            self.browser.scroller.scroll_to_top(view_id, window, cx);
        }
    }

    fn scroll_history_to_end(&self, window: &mut Window, cx: &Context<Self>) {
        let view_id = cx.entity_id();
        if self.browser.edits.open {
            self.browser
                .edits
                .scroller
                .scroll_to_end(view_id, window, cx);
        } else {
            self.browser.scroller.scroll_to_end(view_id, window, cx);
        }
    }

    fn scroll_history_page(&self, direction: f32, window: &mut Window, cx: &Context<Self>) {
        let view_id = cx.entity_id();
        if self.browser.edits.open {
            self.browser
                .edits
                .scroller
                .scroll_page(direction, view_id, window, cx);
        } else {
            self.browser
                .scroller
                .scroll_page(direction, view_id, window, cx);
        }
    }

    fn bind_history_keystrokes(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.browser.keystrokes_bound {
            return;
        }
        self.browser.keystrokes_bound = true;
        let owner = w.window_handle();
        cx.observe_keystrokes(move |s, e, window, cx| {
            let key = &e.keystroke;
            let m = key.modifiers;
            if s.inputs.page != Page::History
                || window.window_handle() != owner
                || window.has_active_dialog(cx)
                || e.context_stack.iter().any(|context| {
                    context.contains("PopupMenu")
                        || context.contains("PopoverContent")
                        || context.contains(dropdown::CHOICE_CONTEXT)
                })
                || s.browser.draft.is_some()
                || s.browser.edits.deleting
            {
                return;
            }
            if key.key == "f"
                && (if cfg!(target_os = "macos") {
                    m.platform && !m.control
                } else {
                    m.control && !m.platform
                })
                && !m.shift
                && !m.alt
                && let Some(input) = s.browser.input.clone()
                && !input.read(cx).is_composing()
            {
                if s.browser.edits.open {
                    s.change_view(View::EditTab(false), cx);
                }
                input.update(cx, |i, cx| {
                    i.focus(window, cx);
                    i.select_all(window, cx);
                });
                return;
            }
            if s.browser
                .input
                .as_ref()
                .is_some_and(|i| i.read(cx).focus_handle(cx).is_focused(window))
            {
                return;
            }
            let plain = !m.control && !m.alt && !m.shift && !m.platform;
            let cmd_only =
                cfg!(target_os = "macos") && m.platform && !m.control && !m.alt && !m.shift;
            match key.key.as_str() {
                "home" if plain => {
                    s.scroll_history_to_top(window, cx);
                    cx.notify();
                }
                "up" if cmd_only => {
                    s.scroll_history_to_top(window, cx);
                    cx.notify();
                }
                "end" if plain => {
                    s.scroll_history_to_end(window, cx);
                    cx.notify();
                }
                "down" if cmd_only => {
                    s.scroll_history_to_end(window, cx);
                    cx.notify();
                }
                "pageup" if plain => {
                    s.scroll_history_page(-1.0, window, cx);
                    cx.notify();
                }
                "pagedown" if plain => {
                    s.scroll_history_page(1.0, window, cx);
                    cx.notify();
                }
                _ => {}
            }
        })
        .detach();
    }

    pub(super) fn history_panel(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        self.bind_history_keystrokes(w, cx);
        let state = &self.browser.edits;
        if state.enabled != Some(true) {
            return self.dictations(w, cx);
        }
        let open = state.open;
        let tabs = self.history_tabs(cx);
        let panel = if open {
            self.edit_records(w, cx)
        } else {
            self.dictations(w, cx)
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(32.))
                    .pb(px(8.))
                    .child(div().w_full().max_w(px(1080.)).child(tabs)),
            )
            .child(panel)
    }
    fn dictations(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let b = &mut self.browser;
        let input = b
            .input
            .get_or_insert_with(|| {
                let input = cx.new(|cx| {
                    InputState::new(w, cx).placeholder(tr("搜索历史，空格分隔多个关键词"))
                });
                cx.subscribe_in(&input, w, |s, i, event: &InputEvent, _, cx| {
                    if s.browser.edits.open
                        || !matches!(event, InputEvent::Change | InputEvent::PressEnter { .. })
                        || i.read(cx).is_composing()
                    {
                        return;
                    }
                    let query = i.read(cx).value().trim().to_owned();
                    let debounce = !query.is_empty() && matches!(event, InputEvent::Change);
                    s.browser.filter.query = query;
                    s.new_search(debounce);
                    cx.notify();
                })
                .detach();
                input
            })
            .clone();
        let b = &self.browser;
        let saving = b.draft.as_ref().is_some_and(|d| d.saving);
        // Input::h only sizes multiline editors. Size the single-line frame itself.
        let mut field = gpui_kit::Styled::h(Input::new(&input), px(34.))
            .text_size(px(14.))
            .disabled(saving)
            .cleanable(true)
            .prefix(Icon::new(IconName::Search).small());
        if b.filter.active() {
            let count = match b.total {
                Some(n) => tr_format!("{n} 条结果", "{n} results"),
                None if b.loading.is_some() => tr("正在搜索…").into(),
                None => tr_format!("已加载 {} 条结果", "Loaded {} results", b.rows.len()),
            };
            field = field.suffix(hint(cx, count));
        }
        let mut tools = div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap(px(8.))
            .child(div().flex_1().min_w_0().child(field))
            .child(
                self.choice(
                    "record-type",
                    176.,
                    saving,
                    TYPES
                        .into_iter()
                        .map(|(label, k)| (tr(label).into(), k == b.filter.kind, k))
                        .collect(),
                    |k| Event::View(View::Kind(k)),
                    cx,
                )
                .h(px(34.)),
            );
        if !b.apps.is_empty() {
            let mut options = vec![(tr("全部应用").into(), b.filter.app.is_none(), None)];
            options.extend(b.apps.iter().map(|a| {
                (
                    a.app_name.clone(),
                    b.filter.app.as_ref() == Some(&a.app_key),
                    Some(a.app_key.clone()),
                )
            }));
            tools = tools.child(
                self.choice(
                    "record-app",
                    150.,
                    saving,
                    options,
                    |key| Event::View(View::App(key)),
                    cx,
                )
                .h(px(34.)),
            );
        }
        let view = cx.entity();
        let panel = div()
            .id("history-browser")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .capture_key_down(cx.listener(move |_, e: &gpui_kit::KeyDownEvent, w, cx| {
                if input.read(cx).is_composing() {
                    return;
                }
                let key = &e.keystroke;
                if key.key == "escape" && input.read(cx).focus_handle(cx).is_focused(w) {
                    input.update(cx, |i, cx| i.replace_all("", w, cx));
                } else {
                    return;
                }
                w.prevent_default();
                cx.stop_propagation();
            }))
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(32.))
                    .pb(px(14.))
                    .child(div().w_full().max_w(px(1080.)).child(tools)),
            );
        let mut body = div().flex().flex_col().flex_1().min_h_0().w_full();
        if let Some(message) = &b.player.error {
            body = body.child(
                div().flex_shrink_0().px(px(32.)).pb(px(8.)).child(
                    div().w_full().max_w(px(1080.)).child(
                        hint(
                            cx,
                            tr_format!("录音播放失败 · {message}", "Playback failed · {message}"),
                        )
                        .text_color(cx.theme().danger),
                    ),
                ),
            );
        }
        if let Some(message) = &b.error {
            body = body.child(
                div().px(px(32.)).child(
                    div().w_full().max_w(px(1080.)).child(
                        line()
                            .child(hint(cx, message.clone()).text_color(cx.theme().danger))
                            .child(self.button("retry-list", tr("重试"), || {
                                Event::Query(Request::Open)
                            })),
                    ),
                ),
            );
        } else if b.rows.is_empty() {
            let loading = b.readers.is_none() || b.loading.is_some();
            let mut empty = div()
                .flex()
                .flex_col()
                .items_center()
                .pt(px(52.))
                .gap_3()
                .w_full()
                .max_w(px(1080.))
                .child(
                    Icon::new(IconName::Search)
                        .with_size(px(28.))
                        .text_color(cx.theme().muted_foreground),
                )
                .child(hint(
                    cx,
                    if loading {
                        tr("正在搜索…")
                    } else if b.filter.active() {
                        tr("没有找到符合条件的记录")
                    } else {
                        tr("暂无历史记录")
                    },
                ));
            if !loading && b.filter.active() {
                empty = empty.child(
                    Button::new("clear-history-search")
                        .label(tr("清除搜索条件"))
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.browser.filter = Filter::default();
                            s.browser
                                .input
                                .as_ref()
                                .unwrap()
                                .update(cx, |i, cx| i.set_value("", w, cx));
                            s.new_search(false);
                            cx.notify();
                        })),
                );
            }
            body = body.child(div().px(px(32.)).child(empty));
        } else {
            let view_id = cx.entity_id();
            let allow_back_to_top = b.draft.is_none();
            let allow_wheel_smoothing = b.draft.is_none();
            let on_back_to_top = {
                let view = view.clone();
                move |w: &mut Window, cx: &mut App| {
                    view.update(cx, |s, cx| {
                        s.browser.scroller.scroll_to_top(cx.entity_id(), w, cx);
                        cx.notify();
                    });
                }
            };
            body = body.tab_group().child(self.browser.scroller.render(
                "history-dictations",
                view_id,
                allow_back_to_top,
                allow_wheel_smoothing,
                move |ix, _, cx| view.update(cx, |s, cx| s.history_row(ix, cx).into_any_element()),
                on_back_to_top,
                w,
                cx,
            ));
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(panel.child(body))
    }

    fn finish_edit(&mut self, save: bool, cx: &mut Context<Self>) {
        let Some(draft) = &mut self.browser.draft else {
            return;
        };
        if draft.saving {
            return;
        }
        if save {
            let text = draft.text.read(cx).value().to_string();
            if text.trim().is_empty() || text == draft.initial {
                return;
            }
            draft.saving = true;
            let _ = self.bus.try_send(Event::Query(Request::Edit {
                id: draft.id.clone(),
                text,
                parents: draft.parents.clone(),
            }));
        } else {
            self.browser.draft = None;
            self.browser.scroller.remeasure();
            self.browser.edits.scroller.remeasure();
        }
        cx.notify();
    }
    fn editor(&self, draft: &Draft, cx: &mut Context<Self>) -> Div {
        let value = draft.text.read(cx).value();
        let can_save = !draft.saving && !value.trim().is_empty() && value.as_str() != draft.initial;
        let changed = value.as_str() != draft.original;
        let key = if cfg!(target_os = "macos") {
            "⌘↩"
        } else {
            "Ctrl+Enter"
        };
        let restore = draft.original.clone();
        let state = draft.text.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .capture_key_down(cx.listener(|s, e: &gpui_kit::KeyDownEvent, _, cx| {
                if s.browser
                    .draft
                    .as_ref()
                    .is_none_or(|d| d.text.read(cx).is_composing())
                {
                    return;
                }
                let key = &e.keystroke;
                let save = key.key == "enter" && (key.modifiers.platform || key.modifiers.control);
                if save || key.key == "escape" {
                    s.finish_edit(save, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                Textarea::new(&draft.text)
                    .disabled(draft.saving)
                    .h(px(112.)),
            )
            .when_some(draft.error.clone(), |d, message| {
                d.child(hint(cx, message).text_color(cx.theme().danger))
            })
            .child(
                line()
                    .child(
                        hint(
                            cx,
                            tr_format!("{key} 保存 · Esc 取消", "{key} to save · Esc to cancel"),
                        )
                        .text_size(px(11.))
                        .truncate(),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(changed, |d| {
                                d.child(
                                    Button::new("restore-edit")
                                        .label(tr("恢复原文"))
                                        .small()
                                        .ghost()
                                        .disabled(draft.saving)
                                        .on_click(move |_, w, cx| {
                                            state.update(cx, |t, cx| {
                                                t.set_value(restore.clone(), w, cx);
                                                t.focus(w, cx);
                                            })
                                        }),
                                )
                            })
                            .child(
                                Button::new("cancel-edit")
                                    .label(tr("取消"))
                                    .small()
                                    .ghost()
                                    .disabled(draft.saving)
                                    .on_click(cx.listener(|s, _, _, cx| s.finish_edit(false, cx))),
                            )
                            .child(
                                Button::new("save-edit")
                                    .label(tr("保存"))
                                    .disabled(!can_save)
                                    .small()
                                    .primary()
                                    .on_click(cx.listener(|s, _, _, cx| s.finish_edit(true, cx))),
                            ),
                    ),
            )
            .when_some(draft.preview.as_ref(), |d, preview| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .p(px(10.))
                        .rounded(px(6.))
                        .bg(cx.theme().group_box)
                        .child(hint(cx, tr("与听写原文对比")).text_size(px(11.)))
                        .child(edits::comparison(preview, true, cx)),
                )
            })
    }
    fn start_edit(
        &mut self,
        id: String,
        original: String,
        value: String,
        parents: Vec<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = cx.new(|cx| {
            TextareaState::new(w, cx)
                .rows(4)
                .default_value(value.clone())
        });
        text.update(cx, |t, cx| t.focus(w, cx));
        cx.subscribe_in(&text, w, |s, t, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change)
                && s.browser.draft.as_ref().is_some_and(|d| d.text == *t)
            {
                s.preview_edit(cx);
            }
        })
        .detach();
        self.browser.draft = Some(Draft {
            id,
            parents,
            text,
            initial: value,
            original,
            saving: false,
            error: None,
            preview: None,
            pending: None,
        });
        self.confirm_delete = None;
        self.preview_edit(cx);
    }
    fn preview_edit(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = &mut self.browser.draft else {
            return;
        };
        draft.error = None;
        draft.pending = None;
        draft.preview = None;
        if self.browser.edits.open {
            let before = draft.original.clone();
            let after = draft.text.read(cx).value().to_string();
            if before != after {
                let editor = draft.text.clone();
                draft.pending = Some(cx.spawn(async move |shell, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(160))
                        .await;
                    let preview = cx
                        .background_executor()
                        .spawn(async move { crate::changes::Comparison::new(&before, &after) })
                        .await;
                    let _ = shell.update(cx, |s, cx| {
                        if let Some(d) = s.browser.draft.as_mut().filter(|d| d.text == editor) {
                            d.preview = Some(preview);
                            s.browser.edits.scroller.remeasure();
                            cx.notify();
                        }
                    });
                }));
            }
        }
        self.browser.scroller.remeasure();
        self.browser.edits.scroller.remeasure();
        cx.notify();
    }
    fn history_row(&self, ix: usize, cx: &mut Context<Self>) -> Div {
        let b = &self.browser;
        let last = ix + 1 == b.rows.len() + usize::from(b.more);
        let Some(r) = b.rows.get(ix) else {
            if b.more && b.loading.is_none() {
                let _ = self.bus.try_send(Event::View(View::More(b.generation)));
            }
            return div().w_full().px(px(32.)).pb(px(16.)).child(
                div()
                    .w_full()
                    .max_w(px(1080.))
                    .child(hint(cx, tr("正在加载…")).py_2()),
            );
        };
        let id = r.id.clone();
        let when = |r: &HistoryRecord| {
            DateTime::parse_from_rfc3339(&r.timestamp)
                .ok()
                .map(|t| t.with_timezone(&Local))
        };
        let today = Local::now().date_naive();
        let time = when(r);
        let day = time.map(|t| t.date_naive());
        let group = ix == 0 || day != when(&b.rows[ix - 1]).map(|t| t.date_naive());
        let mut item = div().w_full().flex().flex_col();
        if group {
            let name = match day {
                Some(day) if day == today => tr("今天").into(),
                Some(day) if day.year() == today.year() => day.format(tr("%-m月%-d日")).to_string(),
                Some(day) => day.format(tr("%Y年%-m月%-d日")).to_string(),
                None => tr("日期未知").into(),
            };
            item = item.child(
                hint(cx, name)
                    .px(px(10.))
                    .pt(px(8.))
                    .pb(px(4.))
                    .line_height(px(19.2)),
            );
        }
        let text = r.edited_text.as_deref().unwrap_or(&r.text);
        let editing = b.draft.as_ref().filter(|draft| draft.id == id);
        let busy = b.draft.as_ref().is_some_and(|draft| draft.saving);
        let deleting = self.confirm_delete.as_ref() == Some(&id);
        let failed = r.error_code != 0;
        let is_read = r.mode == HISTORY_MODE_TRANSLATE_READ;
        let mut meta = div()
            .flex()
            .min_w_0()
            .items_center()
            .gap(px(10.))
            .child(hint(
                cx,
                time.map(|t| t.format("%H:%M").to_string())
                    .unwrap_or_default(),
            ));
        let tag = |text: String| {
            hint(cx, text)
                .px(px(6.))
                .py(px(2.))
                .rounded(px(4.))
                .bg(cx.theme().group_box)
                .truncate()
        };
        if let Some(app) = &r.target_app_name {
            meta = meta.child(super::targets::history_icon(r, cx)).child(
                tag(app.clone())
                    .max_w(px(122.))
                    .text_color(cx.theme().foreground),
            );
        }
        if failed {
            meta = meta.child(tag(tr("识别失败").into()).text_color(cx.theme().danger));
        } else if is_read {
            meta = meta.child(tag(tr("翻译朗读").into()));
        } else if r.mode.starts_with(HISTORY_MODE_TRANSLATE_PREFIX) {
            meta = meta.child(tag(tr("翻译听写").into()));
        } else if r.ai_correction_applied {
            meta = meta.child(tag(tr("AI 纠错").into()));
        }
        if r.edited_text.is_some() {
            meta = meta.child(tag(tr("已修改").into()));
        }
        if r.has_edit_conflict {
            meta = meta.child(tag(tr("另一版修改").into()).text_color(cx.theme().danger));
        }
        let duration = detail::duration(r.duration_ms);
        let mut controls = div().flex().items_center().gap(px(3.)).flex_shrink_0();
        if deleting {
            controls = controls
                .child(
                    Button::new("cancel-remove")
                        .label(tr("取消"))
                        .small()
                        .ghost()
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.confirm_delete = None;
                            cx.notify();
                        })),
                )
                .child(
                    self.button("confirm-remove", tr("确认删除"), move || {
                        Event::Delete(id.clone())
                    })
                    .small()
                    .danger(),
                );
        } else if editing.is_none() {
            let tool = |name: &'static str, svg: &'static [u8], label: &'static str| {
                Button::new(format!("{name}-{}", r.id))
                    .ghost()
                    .small()
                    // Keep the larger hit target without scaling the glyph with it.
                    .when(name == "play", |b| b.size(px(30.)))
                    .icon(Icon::default().data(svg))
                    .accessibility_label(label)
                    .tooltip(label)
                    .when(name != "play" || !b.player.owns(&r.id), |button| {
                        button
                            .opacity(0.)
                            .group_hover("history-row", |style| style.opacity(1.))
                            .in_focus(|style| style.opacity(1.))
                    })
            };
            let play_id = id.clone();
            let playing = b.player.owns(&play_id);
            let (symbol, label) = if playing {
                (icons::STOP, tr("停止播放"))
            } else {
                (icons::PLAY, tr("播放录音"))
            };
            let content = text.to_owned();
            let key = id.clone();
            controls = controls
                .child(
                    tool("play", symbol, label)
                        .disabled(r.audio_path.is_none())
                        .when(playing, |tool| tool.text_color(cx.theme().primary))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.browser.player.toggle(play_id.clone(), &s.bus);
                            cx.notify();
                        })),
                )
                .child(
                    tool("copy", icons::COPY, tr("复制"))
                        .disabled(text.is_empty())
                        .on_click(move |_, w, cx| detail::copy(&content, w, cx)),
                )
                .child(
                    tool("edit", icons::EDIT, tr("编辑"))
                        .disabled(failed || text.is_empty() || busy)
                        .on_click(cx.listener(move |s, _, w, cx| {
                            let Some(row) = s.browser.rows.iter().find(|r| r.id == key) else {
                                return;
                            };
                            let value = row.edited_text.as_ref().unwrap_or(&row.text).clone();
                            let parents = row.active_edit_id.clone().into_iter().collect();
                            s.start_edit(key.clone(), row.text.clone(), value, parents, w, cx);
                        })),
                )
                .child(
                    tool("delete", icons::TRASH, tr("删除"))
                        .disabled(busy)
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.confirm_delete = Some(id.clone());
                            cx.notify();
                        })),
                )
                .child(self.more_actions(r, busy, cx));
        }
        if !group {
            item = item.child(div().mx(px(10.)).h(px(1.)).bg(cx.theme().sidebar_border));
        }
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .px(px(10.))
            .pt(px(10.))
            .pb(px(12.))
            .rounded(px(6.))
            .child(
                line().min_h(px(26.)).child(meta).child(
                    div()
                        .flex()
                        .items_center()
                        .flex_shrink_0()
                        .child(hint(cx, duration).mr_1())
                        .child(
                            controls
                                .id(format!("tools-{}", r.id))
                                .on_click(|_, _, cx| cx.stop_propagation())
                                .on_key_down(|e, _, cx| {
                                    if e.keystroke.key == "enter" {
                                        cx.stop_propagation();
                                    }
                                }),
                        ),
                ),
            );
        if let Some(draft) = editing {
            body = body.child(self.editor(draft, cx));
        } else {
            let query = &b.displayed;
            let styled = |text: &str, spans: Vec<std::ops::Range<usize>>| {
                StyledText::new(text.to_owned()).with_highlights(spans.into_iter().map(|range| {
                    (
                        range,
                        HighlightStyle {
                            background_color: Some(cx.theme().primary.opacity(0.22)),
                            ..Default::default()
                        },
                    )
                }))
            };
            let preview = excerpt(text, query);
            let mut clipped = preview != text;
            body = body.child(
                div()
                    .text_size(px(14.))
                    .line_height(px(14. * 1.65))
                    .child(styled(&preview, matches(&preview, query))),
            );
            if !query.is_empty() {
                let visible = text.to_ascii_lowercase();
                let mut missing: Vec<_> = query
                    .split_whitespace()
                    .map(str::to_ascii_lowercase)
                    .filter(|q| !visible.contains(q))
                    .collect();
                for (label, source) in [
                    (tr("修改前"), Some(r.text.as_str())),
                    (
                        if is_read {
                            tr("原文")
                        } else {
                            tr("原始识别")
                        },
                        r.original_text.as_deref(),
                    ),
                ] {
                    if missing.is_empty() {
                        break;
                    }
                    let Some(src) = source else { continue };
                    let folded = src.to_ascii_lowercase();
                    let words = missing.join(" ");
                    let count = missing.len();
                    missing.retain(|q| !folded.contains(q));
                    if missing.len() == count {
                        continue;
                    }
                    let part = excerpt(src, &words);
                    clipped |= part != src;
                    body = body.child(
                        hint(cx, format!("{label}　")).child(styled(&part, matches(&part, &words))),
                    );
                }
                if clipped {
                    let key = r.id.clone();
                    body = body.child(
                        div().flex().child(
                            Button::new(format!("full-{key}"))
                                .label(tr("查看全文"))
                                .small()
                                .ghost()
                                .text_color(cx.theme().primary)
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    cx.stop_propagation();
                                    s.browser.details.open(key.clone(), s.bus.clone(), w, cx);
                                })),
                        ),
                    );
                }
            }
            if failed {
                body = body.child(
                    hint(
                        cx,
                        r.error_message
                            .clone()
                            .unwrap_or_else(|| tr("语音识别失败").into()),
                    )
                    .text_color(cx.theme().danger),
                );
            }
        }
        let wrap = |content: Div| {
            // Keep 32px text margins while letting the row hover surface extend
            // 10px into the gutter (22px from the window edge, leaving 20px of
            // clear space between the rightmost ⋮ control and the scrollbar).
            div()
                .w_full()
                .pl(px(22.))
                .pr(px(22.))
                .when(last, |d| d.pb(px(16.)))
                .child(content.max_w(px(1100.)))
        };
        if editing.is_some() || deleting {
            return wrap(item.child(body));
        }
        let key = r.id.clone();
        let by_key = key.clone();
        wrap(
            item.child(
                body.id(format!("history-{key}"))
                    .role(gpui_kit::Role::ListItem)
                    .group("history-row")
                    .hover(|d| d.bg(cx.theme().group_box))
                    .tab_index(0)
                    .focus_visible(|style| style.bg(cx.theme().primary.opacity(0.08)))
                    .cursor_pointer()
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.browser.details.open(key.clone(), s.bus.clone(), w, cx);
                    }))
                    .on_key_down(cx.listener(move |s, e: &gpui_kit::KeyDownEvent, w, cx| {
                        if e.keystroke.key == "enter" {
                            s.browser.details.open(by_key.clone(), s.bus.clone(), w, cx);
                            cx.stop_propagation();
                        }
                    })),
            ),
        )
    }
}

// Match the original short preview, using character boundaries for every slice.
fn excerpt<'a>(text: &'a str, query: &str) -> std::borrow::Cow<'a, str> {
    if query.is_empty() || text.chars().nth(140).is_none() {
        return text.into();
    }
    let folded = text.to_ascii_lowercase();
    let (hit, len) = query
        .split_whitespace()
        .filter_map(|word| {
            folded
                .find(&word.to_ascii_lowercase())
                .map(|i| (i, word.len()))
        })
        .min_by_key(|&(i, _)| i)
        .unwrap_or_default();
    let before = &text[..hit];
    let mut start = 0;
    if let Some((lead, _)) = before.char_indices().rev().nth(27)
        && lead > 0
    {
        let from = before.char_indices().rev().nth(59).map_or(0, |(i, _)| i);
        start = ["。", "！", "？", "；", "\n", ". ", "! ", "? ", "; "]
            .into_iter()
            .filter_map(|end| before[from..].rfind(end).map(|i| from + i + end.len()))
            .max()
            .unwrap_or(lead);
        start = hit - before[start..].trim_start().len();
    }
    let end = text[start..]
        .char_indices()
        .nth(140)
        .map_or(text.len(), |(i, _)| start + i)
        .max(hit + len);
    format!(
        "{}{}{}",
        if start > 0 { "…" } else { "" },
        &text[start..end],
        if end < text.len() { "…" } else { "" }
    )
    .into()
}

// SQLite lower() folds only ASCII here. Keep byte offsets valid for Unicode and
// merge intersecting highlights before handing them to GPUI.
fn matches(text: &str, query: &str) -> Vec<std::ops::Range<usize>> {
    if query.is_empty() {
        return vec![];
    }
    let folded = text.to_ascii_lowercase();
    let mut spans = Vec::new();
    for token in query.split_whitespace() {
        let word = token.to_ascii_lowercase();
        let mut cursor = 0;
        while let Some(at) = folded[cursor..].find(&word) {
            let start = cursor + at;
            spans.push(start..start + word.len());
            cursor = start + word.chars().next().unwrap().len_utf8();
        }
    }
    spans.sort_unstable_by_key(|s| s.start);
    let mut out: Vec<std::ops::Range<usize>> = Vec::new();
    for span in spans {
        if let Some(last) = out.last_mut()
            && span.start <= last.end
        {
            last.end = last.end.max(span.end);
        } else {
            out.push(span);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_search_clips_long_text_around_the_match() {
        let text = format!("{}。  会议时间 {}", "😊".repeat(300), "文".repeat(220));
        let part = excerpt(&text, "时间");
        assert!(part.starts_with("…会议时间") && part.ends_with('…'));
        assert_eq!(excerpt(&text, ""), text);
        assert_eq!(matches("aaaa", "aaa"), vec![0..4]);
    }

    #[test]
    fn literal_matches_keep_utf8_boundaries_and_combine_overlaps() {
        let text = "😊 GPui_50% 中文";
        let spans = matches(text, "gpUI ui_ % 中文");
        assert_eq!(
            spans.into_iter().map(|r| &text[r]).collect::<Vec<_>>(),
            ["GPui_", "%", "中文"]
        );
    }
}

#[cfg(all(test, feature = "settings-ui-tests"))]
mod ui_tests {
    use super::*;
    use gpui_kit::{TestAppContext, test::TestWindowExt};

    fn mount_history(
        cx: &mut TestAppContext,
    ) -> (gpui_kit::AnyWindowHandle, gpui_kit::Entity<Shell>) {
        let (handle, shell, _) =
            super::super::settings_tests::mount(cx, Page::History, &Default::default());
        shell.update(cx, |s, cx| {
            let rows = (0..60)
                .map(|index| {
                    let mut row = HistoryRecord::translated_reading(
                        format!("sample {index}"),
                        "样本\n".repeat(if index >= 42 { 8 } else { 1 }),
                        "fixture".into(),
                    );
                    row.id = format!("test-{index}");
                    row
                })
                .collect::<Vec<_>>();
            s.browser.loading = Some(0);
            s.browser.accept(rows.len(), Ok(rows));
            cx.notify();
        });
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            w.render_frame(cx);
        })
        .unwrap();
        (handle.into(), shell)
    }

    #[gpui_kit::test]
    async fn resizing_closes_history_actions(cx: &mut TestAppContext) {
        let (handle, _) = mount_history(cx);
        cx.update_window(handle, |_, w, cx| {
            w.simulate_mouse_move(w.find("more-test-0").bounds().center(), cx);
            w.render_frame(cx);
            w.click("more-test-0", cx);
            w.render_frame(cx);
            assert!(w.try_find("popup-menu").is_some());
        })
        .unwrap();
        cx.simulate_window_resize(handle, gpui_kit::size(px(840.), px(650.)));
        cx.run_until_parked();
        cx.update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("popup-menu").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    async fn menu_navigation_does_not_scroll_history(cx: &mut TestAppContext) {
        let (handle, shell) = mount_history(cx);
        for menu in ["record-type", "more-test-0"] {
            cx.update_window(handle, |_, w, cx| {
                w.simulate_mouse_move(w.find(menu).bounds().center(), cx);
                w.render_frame(cx);
                w.click(menu, cx);
                w.render_frame(cx);
                w.press("end", cx);
                w.render_frame(cx);
                w.press("escape", cx);
                w.render_frame(cx);
            })
            .unwrap();
            assert_eq!(
                shell.read_with(cx, |s, _| s.browser.scroller.scroll_top_px()),
                px(0.),
                "{menu}"
            );
        }
    }

    #[gpui_kit::test]
    async fn end_reaches_the_last_row_after_measuring_long_records(cx: &mut TestAppContext) {
        let (handle, shell) = mount_history(cx);
        cx.update_window(handle, |_, w, cx| {
            cx.set_reduce_motion(false);
            w.press("end", cx);
        })
        .unwrap();
        for _ in 0..12 {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(50));
            cx.update_window(handle, |_, w, cx| {
                w.simulate_next_frame(cx);
                w.render_frame(cx);
            })
            .unwrap();
        }
        shell.read_with(cx, |s, _| {
            let list = &s.browser.scroller;
            assert!(list.max_scroll_px() > px(0.));
            assert_eq!(list.scroll_top_px(), list.max_scroll_px());
        });
    }

    #[gpui_kit::test]
    async fn back_to_latest_animates(cx: &mut TestAppContext) {
        check_back_to_latest(cx, false);
    }

    #[gpui_kit::test]
    async fn back_to_latest_respects_reduced_motion(cx: &mut TestAppContext) {
        check_back_to_latest(cx, true);
    }

    fn check_back_to_latest(cx: &mut TestAppContext, reduce_motion: bool) {
        let (handle, shell) = mount_history(cx);
        shell.update(cx, |s, cx| {
            s.browser.scroller.scroll_to(gpui_kit::ListOffset {
                item_ix: 30,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
        cx.update_window(handle, |_, w, cx| w.render_frame(cx))
            .unwrap();
        let start = shell.read_with(cx, |s, _| s.browser.scroller.scroll_top_px());
        assert!(start > px(280.));
        cx.update_window(handle, |_, w, cx| {
            cx.set_reduce_motion(reduce_motion);
            w.click("history-dictations-back-to-top", cx);
        })
        .unwrap();
        let after_click = shell.read_with(cx, |s, _| s.browser.scroller.scroll_top_px());
        if !reduce_motion || crate::platform::is_remote_session() {
            assert_eq!(after_click, start);
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(100));
            cx.update_window(handle, |_, w, cx| {
                w.simulate_next_frame(cx);
                w.render_frame(cx);
            })
            .unwrap();
            let during = shell.read_with(cx, |s, _| s.browser.scroller.scroll_top_px());
            assert!(during > px(0.) && during < start);
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(1));
            cx.update_window(handle, |_, w, cx| {
                w.simulate_next_frame(cx);
                w.render_frame(cx);
            })
            .unwrap();
            assert_eq!(
                shell.read_with(cx, |s, _| s.browser.scroller.scroll_top_px()),
                px(0.)
            );
        } else {
            assert_eq!(after_click, px(0.));
        }
    }

    #[gpui_kit::test]
    async fn play_and_stop_keep_the_same_hit_target(cx: &mut TestAppContext) {
        let (handle, shell, rx) =
            super::super::settings_tests::mount(cx, Page::History, &Default::default());
        shell.update(cx, |s, cx| {
            let mut row =
                HistoryRecord::translated_reading("sample".into(), "样本".into(), "fixture".into());
            row.id = "test".into();
            row.duration_ms = 29_000;
            row.audio_path = Some("fixture.ogg".into());
            s.browser.loading = Some(0);
            s.browser.accept(PAGE, Ok(vec![row]));
            cx.notify();
        });
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            w.simulate_mouse_move(w.find("play-test").bounds().center(), cx);
            w.render_frame(cx);
            let before = w.find("play-test").bounds();
            assert_eq!(before.size, gpui_kit::size(px(30.), px(30.)));
            w.click("play-test", cx);
            w.render_frame(cx);
            assert_eq!(w.find("play-test").bounds(), before);
            w.click("play-test", cx);
        })
        .unwrap();
        let Ok(Event::Query(Request::Recording(_, token))) = rx.try_recv() else {
            panic!("expected recording lookup")
        };
        assert!(token.is_cancelled());
    }
}
