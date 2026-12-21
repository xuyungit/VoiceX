use super::*;
use crate::changes::{self, Comparison, Line};
use crate::post_edit::diagnostics::{self, Reason, Status};
use gpui_kit::TestSupportExt;
use std::collections::HashSet;
fn description(snapshot: diagnostics::Snapshot) -> String {
    let text = match snapshot.status {
        Status::Disabled => tr("已关闭"),
        Status::Ready => tr("已开启，等待下一次普通听写"),
        Status::Verifying => tr("正在核对输入位置"),
        Status::Observing => tr("已确认基线，正在观察"),
        Status::ObservedUnchanged => tr("观察结束：未观察到净修改"),
        Status::ObservedEdited => tr("观察结束：观察到净修改"),
        Status::Partial => tr("未能完整观察"),
        Status::Ambiguous => tr("文字范围无法确定"),
        Status::BaselineUnavailable => tr("未能确认输入基线"),
        Status::Skipped => tr("本次未观察"),
        Status::ReadFailed => tr("读取失败"),
    };
    let reason = match snapshot.reason {
        Reason::None => "",
        Reason::ModeExcluded => tr("翻译模式不参与"),
        Reason::RemoteTargetUnsupported => tr("远程目标暂不支持"),
        Reason::TargetUnavailable => tr("无法确认目标应用"),
        Reason::SecureInput => tr("安全输入框"),
        Reason::SecurityUnknown => tr("无法确认输入框是否安全"),
        Reason::UnsupportedControl => tr("输入框不支持所需读取能力"),
        Reason::PermissionDenied => tr("缺少系统辅助功能权限"),
        Reason::TargetChanged => tr("目标或焦点已改变"),
        Reason::NoValue => tr("输入框未提供所需数据"),
        Reason::TooLarge => tr("局部范围超过读取上限"),
        Reason::ReadTimeout => tr("读取超时或观察器繁忙"),
        Reason::NativeError => tr("系统读取失败"),
        Reason::PreReadUnavailable => tr("未取得可信的注入前快照"),
        Reason::BaselineTransformed => tr("无法用读回内容确认本次输入"),
        Reason::DispatchFailed => tr("输入命令未完整发出"),
        Reason::Interrupted => tr("观察被新录音或取消中断"),
        Reason::FieldCleared => tr("输入框被清空"),
        Reason::RangeAmbiguous => tr("修改范围存在歧义"),
        Reason::BudgetExceeded => tr("超过处理预算"),
        Reason::Timeout => tr("达到观察时限"),
        Reason::SessionCancelled => tr("录音会话已取消"),
        Reason::CompositionActive => tr("输入法正在组词"),
        Reason::FocusLeft => tr("焦点离开目标输入框"),
        Reason::NextRecording => tr("开始下一次录音"),
        Reason::NextInjection => tr("发生下一次文字注入"),
        Reason::ElementDestroyed => tr("目标输入框已销毁"),
    };
    let mut out = text.to_owned();
    if !reason.is_empty() {
        out.push_str(" · ");
        out.push_str(reason);
    }
    if let (Some(i), Some(d), Some(s)) = (
        snapshot.insertions,
        snapshot.deletions,
        snapshot.substitutions,
    ) {
        out.push_str(&format!(" · +{i}  −{d}  ↔ {s}"));
    }
    out
}

pub(super) struct State {
    pub(super) enabled: Option<bool>,
    pub(super) saving: bool,
    pub(super) open: bool,
    pub(super) loading: bool,
    pub(super) deleting: bool,
    pub(super) key: u64,
    pub(super) more: bool,
    pub(super) error: Option<String>,
    pub(super) scroller: HistoryScroller,
    tracking_error: Option<String>,
    save_failed: bool,
    rows: Vec<changes::Pair>,
    expanded: HashSet<String>,
}
impl State {
    pub(super) fn new() -> Self {
        Self {
            enabled: None,
            saving: false,
            open: false,
            loading: false,
            deleting: false,
            key: 0,
            more: false,
            error: None,
            scroller: HistoryScroller::new(px(136.)),
            tracking_error: None,
            save_failed: false,
            rows: vec![],
            expanded: HashSet::new(),
        }
    }
    pub(super) fn tracking(&mut self, result: Result<bool, String>) {
        self.saving = false;
        self.tracking_error = None;
        match result {
            Err(e) => self.tracking_error = Some(e),
            Ok(enabled) => {
                self.enabled = Some(enabled);
                if !enabled {
                    self.open = false;
                    self.key += 1;
                    self.loading = false;
                    self.rows.clear();
                    self.expanded.clear();
                    self.scroller.reset(0);
                }
            }
        }
    }
    pub(super) fn load(&mut self, bus: &Bus, more: bool) {
        self.key += 1;
        self.loading = true;
        self.error = None;
        let (offset, n) = if more {
            (self.rows.len(), PAGE)
        } else {
            (0, self.rows.len().max(PAGE))
        };
        let _ = bus.try_send(Event::Query(Request::Comparisons(self.key, offset, n)));
    }
    pub(super) fn accept(
        &mut self,
        key: u64,
        offset: usize,
        result: Result<changes::Page, String>,
    ) {
        if key != self.key {
            return;
        }
        self.loading = false;
        let page = match result {
            Ok(p) => p,
            Err(e) => {
                self.error = Some(e);
                return;
            }
        };
        self.more = page.more;
        self.save_failed = page.save_failed;
        self.rows.truncate(offset);
        self.rows.extend(page.rows);
        if offset == 0 && self.scroller.item_count() == 0 {
            self.scroller
                .reset(self.rows.len() + usize::from(self.more));
        } else {
            self.scroller.splice(
                offset..self.scroller.item_count(),
                self.rows.len() - offset + usize::from(self.more),
            );
        }
    }
}

impl Shell {
    pub(in crate::shell) fn tracking_setting(&self, locked: bool, cx: &App) -> Div {
        let e = &self.browser.edits;
        let tx = self.bus.clone();
        let title = tr("记录输入后的修改");
        let toggle = Switch::new("post-edit")
            .checked(e.enabled == Some(true))
            .disabled(locked || e.enabled.is_none() || e.saving)
            .accessibility_label(title)
            .on_change(move |on, _, _| {
                let _ = tx.try_send(Event::View(View::Tracking(*on)));
            });
        let mut labels=div().flex().flex_col().flex_1().gap(px(4.))
            .child(inputs::label(cx,title,tr("听写后短时读取目标输入框里你对这段文字的修改，在「历史 → 修改记录」中查看。修改随听写记录一同清理，默认只保存在本机，可在同步设置中手动导入。")));
        if let Some(err) = &e.tracking_error {
            labels = labels.child(hint(cx, err.clone()).text_color(cx.theme().danger));
        } else if e.enabled == Some(true) {
            labels = labels.child(hint(cx, description(diagnostics::snapshot())));
        }
        inputs::row_base(cx, true).child(labels).child(toggle)
    }
    pub(super) fn history_tabs(&self, cx: &App) -> Div {
        let b = &self.browser;
        let mut row = div()
            .flex()
            .items_center()
            .gap(px(36.))
            .text_size(px(14.))
            .border_b_1()
            .border_color(cx.theme().sidebar_border);
        for (open, title) in [(false, tr("全部听写")), (true, tr("修改记录"))] {
            let active = open == b.edits.open;
            let tx = self.bus.clone();
            row = row.child(
                div()
                    .id(if open { "tab-edits" } else { "tab-dictations" })
                    .role(gpui_kit::Role::Tab)
                    .aria_label(title)
                    .aria_selected(active)
                    .tab_index(0)
                    .py(px(8.))
                    .border_b_2()
                    .border_color(if active {
                        cx.theme().primary
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .when(active, |d| {
                        d.text_color(cx.theme().primary)
                            .font_weight(FontWeight::MEDIUM)
                    })
                    .when(!active && b.draft.is_none() && !b.edits.deleting, |d| {
                        d.cursor_pointer().on_click(move |_, _, _| {
                            let _ = tx.try_send(Event::View(View::EditTab(open)));
                        })
                    })
                    .child(title)
                    .test_support(),
            );
        }
        row
    }

    pub(super) fn edit_records(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let e = &self.browser.edits;
        let mut body = div().flex().flex_col().flex_1().min_h_0().w_full();
        if e.save_failed {
            body =
                body.child(div().flex_shrink_0().px(px(32.)).pb(px(8.)).child(
                    div().w_full().max_w(px(1080.)).child(
                        hint(cx, tr("最近一次修改未能保存。")).text_color(cx.theme().danger),
                    ),
                ));
        }
        if let Some(err) = &e.error {
            return body.child(
                div().px(px(32.)).child(
                    div().w_full().max_w(px(1080.)).child(
                        line()
                            .child(hint(cx, err.clone()).text_color(cx.theme().danger))
                            .child(self.button("retry-edits", tr("重试"), || {
                                Event::View(View::ReloadEdits)
                            })),
                    ),
                ),
            );
        }
        if e.rows.is_empty() {
            let mut empty = div()
                .flex()
                .flex_col()
                .pt(px(90.))
                .items_center()
                .gap(px(8.))
                .w_full()
                .max_w(px(1080.));
            if e.loading {
                empty = empty.child(hint(cx, tr("正在加载…")));
            } else {
                empty = empty.child(tr("暂无修改记录")).child(
                    hint(
                        cx,
                        tr("在原输入框里只增删末尾的句号或首尾空白时，这里不单独列出。你仍可在「全部听写」中查看和编辑最终文本。"),
                    )
                    .max_w(px(420.))
                    .line_height(px(21.))
                    .text_center(),
                );
            }
            return body.child(div().px(px(32.)).child(empty));
        }
        let view = cx.entity();
        let view_id = cx.entity_id();
        let allow_back_to_top = self.browser.draft.is_none();
        let allow_wheel_smoothing = self.browser.draft.is_none();
        let on_back_to_top = {
            let view = view.clone();
            move |w: &mut Window, cx: &mut App| {
                view.update(cx, |s, cx| {
                    s.browser
                        .edits
                        .scroller
                        .scroll_to_top(cx.entity_id(), w, cx);
                    cx.notify();
                });
            }
        };
        body.child(self.browser.edits.scroller.render(
            "history-edits",
            view_id,
            allow_back_to_top,
            allow_wheel_smoothing,
            move |ix, _, cx| view.update(cx, |s, cx| s.edit_row(ix, cx).into_any_element()),
            on_back_to_top,
            w,
            cx,
        ))
    }

    fn edit_row(&self, ix: usize, cx: &mut Context<Self>) -> Div {
        let state = &self.browser.edits;
        let last = ix + 1 == state.rows.len() + usize::from(state.more);
        let Some(pair) = state.rows.get(ix) else {
            if state.more && !state.loading {
                let _ = self.bus.try_send(Event::View(View::MoreEdits(state.key)));
            }
            return div().w_full().px(px(32.)).pb(px(16.)).child(
                div()
                    .w_full()
                    .max_w(px(1080.))
                    .child(hint(cx, tr("正在加载…"))),
            );
        };
        let r = &pair.entry.record;
        let id = r.id.clone();
        let source = r.record_id.clone();
        let stamp = |s: &str| {
            DateTime::parse_from_rfc3339(s)
                .ok()
                .map(|t| t.with_timezone(&Local))
        };
        let at = stamp(&r.timestamp);
        let mut item = div().w_full().flex().flex_col();
        let mut row = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .py(px(16.))
            .border_b_1()
            .border_color(cx.theme().sidebar_border);
        if let Some(t) = at
            && (ix == 0
                || stamp(&state.rows[ix - 1].entry.record.timestamp).map(|p| p.date_naive())
                    != Some(t.date_naive()))
        {
            item = item.child(
                hint(cx, t.format(tr("%Y年%-m月%-d日")).to_string())
                    .font_weight(FontWeight::SEMIBOLD)
                    .pt(px(if ix == 0 { 4. } else { 20. }))
                    .pb(px(6.))
                    .line_height(px(17.6))
                    .text_size(px(11.)),
            );
        }
        let draft = self.browser.draft.as_ref().filter(|d| d.id == source);
        let deleting = self.confirm_delete.as_ref() == Some(&id);
        let mut meta = div().flex().items_center().gap(px(6.)).min_w_0().child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(12.))
                .child(
                    at.map(|t| t.format("%H:%M").to_string())
                        .unwrap_or_default(),
                ),
        );
        if let Some(app) = &r.app_name {
            meta = meta
                .child(targets::edit_icon(&pair.entry, cx))
                .child(hint(cx, app.clone()).text_size(px(11.)).truncate());
        }
        if !r.complete {
            meta = meta.child(hint(cx, tr("记录不完整")));
        }
        let mut tools = div().flex().items_center().flex_shrink_0().gap(px(5.));
        if deleting {
            tools = tools
                .child(
                    Button::new("cancel-discard")
                        .small()
                        .ghost()
                        .label(tr("取消"))
                        .disabled(state.deleting)
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.confirm_delete = None;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("discard-edit")
                        .small()
                        .danger()
                        .disabled(state.deleting)
                        .label(tr("确认删除"))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.browser.edits.deleting = true;
                            let _ = s.bus.try_send(Event::Query(Request::DiscardEdit(
                                id.clone(),
                                source.clone(),
                            )));
                            cx.notify();
                        })),
                );
        } else if draft.is_none() {
            let before = r.original_text.clone();
            let after = r.edited_text.clone();
            let key = id.clone();
            let entry_id = id.clone();
            tools = tools
                .child(
                    Button::new("change-text")
                        .label(tr("编辑"))
                        .ghost()
                        .small()
                        .disabled(self.browser.draft.is_some() || state.deleting)
                        .on_click(cx.listener(move |s, _, w, cx| {
                            let Some(pair) = s
                                .browser
                                .edits
                                .rows
                                .iter()
                                .find(|p| p.entry.record.id == key)
                            else {
                                return;
                            };
                            let entry = &pair.entry;
                            s.start_edit(
                                entry.record.record_id.clone(),
                                entry.record.original_text.clone(),
                                entry.record.edited_text.clone(),
                                entry.active_edit_id.iter().cloned().collect(),
                                w,
                                cx,
                            );
                        })),
                )
                .child(
                    Button::new("copy-final")
                        .label(tr("复制"))
                        .ghost()
                        .small()
                        .on_click(move |_, w, cx| detail::copy(&after, w, cx)),
                )
                .child(
                    Button::new("edit-more")
                        .ghost()
                        .small()
                        .label("•••")
                        .disabled(self.browser.draft.is_some() || state.deleting)
                        .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, {
                            let shell = cx.entity().downgrade();
                            move |menu, w, cx| {
                                dropdown::dismiss_commands_on_resize(w, cx);
                                let key = entry_id.clone();
                                let original = before.clone();
                                let target = shell.clone();
                                menu.item(
                                    inputs::menu_label(tr("复制原文"))
                                        .on_click(move |_, w, cx| detail::copy(&original, w, cx)),
                                )
                                .item(
                                    inputs::menu_label(tr("删除")).on_click(move |_, _, cx| {
                                        let _ = target.update(cx, |s, cx| {
                                            s.confirm_delete = Some(key.clone());
                                            s.browser.edits.scroller.remeasure();
                                            cx.notify();
                                        });
                                    }),
                                )
                            }
                        }),
                );
        }
        row = row.child(line().min_h(px(24.)).child(meta).child(tools));
        if deleting {
            row=row.child(hint(cx,tr("这条听写将恢复为听写原文，修改结果无法找回。目标应用中已有的文字不受影响。")).text_color(cx.theme().danger));
        }
        let wrap = |content: Div| {
            div()
                .w_full()
                .px(px(32.))
                .when(last, |d| d.pb(px(16.)))
                .child(content.max_w(px(1080.)))
        };
        if let Some(d) = draft {
            return wrap(item.child(row.id(format!("change-{}", r.id)).child(self.editor(d, cx))));
        }
        let expanded = state.expanded.contains(&r.id);
        let diff = &pair.diff;
        row = row.child(comparison(diff, expanded, cx));
        if diff.short.is_some() {
            let key = r.id.clone();
            row = row.child(
                div().flex().justify_end().child(
                    Button::new("expand-edit")
                        .small()
                        .ghost()
                        .label(if expanded {
                            tr("收起")
                        } else {
                            tr("展开全文")
                        })
                        .on_click(cx.listener(move |s, _, _, cx| {
                            let state = &mut s.browser.edits;
                            if !state.expanded.remove(&key) {
                                state.expanded.insert(key.clone());
                            }
                            state.scroller.remeasure();
                            cx.notify();
                        })),
                ),
            );
        }
        wrap(item.child(row.id(format!("change-{}", r.id))))
    }
}

pub(super) fn comparison(diff: &Comparison, expanded: bool, cx: &App) -> Div {
    let lines = if expanded {
        &diff.full
    } else {
        diff.short.as_ref().unwrap_or(&diff.full)
    };
    let mut body = div()
        .flex()
        .flex_col()
        .gap(px(3.))
        .text_size(px(14.))
        .line_height(px(14. * 1.85));
    if let Some(original) = &lines.original {
        body = body
            .child(hint(cx, tr("听写原文")).text_size(px(11.)))
            .child(
                div()
                    .text_color(cx.theme().muted_foreground)
                    .child(marked(original, cx)),
            )
            .child(hint(cx, tr("修改结果")).text_size(px(11.)).mt(px(5.)));
    }
    body.child(marked(&lines.edited, cx))
}
fn marked(line: &Line, cx: &App) -> StyledText {
    StyledText::new(line.text.clone()).with_highlights(line.marks.iter().map(|(range, added)| {
        let style = if *added {
            HighlightStyle {
                background_color: Some(cx.theme().success.opacity(0.2)),
                ..Default::default()
            }
        } else {
            HighlightStyle {
                color: Some(cx.theme().danger),
                strikethrough: Some(gpui_kit::StrikethroughStyle {
                    color: None,
                    thickness: px(1.),
                }),
                ..Default::default()
            }
        };
        (range.clone(), style)
    }))
}
