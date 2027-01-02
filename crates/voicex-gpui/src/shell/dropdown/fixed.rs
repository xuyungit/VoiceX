//! Align the committed row with the field when possible, otherwise clear the field.
use super::*;
use gpui::{
    ElementId, Entity, FocusHandle, MouseButton, Pixels, Role, TestSupportExt,
    base::{
        A11yDisabledExt, Popup, Select,
        actions::{Cancel, Confirm, SelectDown, SelectUp},
    },
};
use std::rc::Rc;

pub(in crate::shell) fn fixed<T: Clone + 'static>(
    id: ElementId,
    width: f32,
    disabled: bool,
    options: impl IntoIterator<Item = (String, T, bool)>,
    selected: Option<usize>,
    change: impl Fn(T, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    grouped(id, width, disabled, options, selected, None, change, cx)
}

pub(in crate::shell) fn grouped<T: Clone + 'static>(
    id: ElementId,
    width: f32,
    disabled: bool,
    options: impl IntoIterator<Item = (String, T, bool)>,
    selected: Option<usize>,
    divider: Option<usize>,
    change: impl Fn(T, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let (rows, values): (Vec<_>, Vec<_>) = options
        .into_iter()
        .map(|(title, value, enabled)| {
            (
                Row {
                    title,
                    enabled,
                    icon: None,
                },
                value,
            )
        })
        .unzip();
    let disabled = disabled || rows.is_empty();
    frame(cx, width, disabled).child(Fixed {
        id,
        width,
        disabled,
        rows,
        divider,
        multi: None,
        selected,
        choose: Box::new(move |ix, w, cx| change(values[ix].clone(), w, cx)),
        button: None,
    })
}

// The ASR suffix and the appearance icon provide their own button and focus stop.
pub(in crate::shell) fn button_picker(
    id: &'static str,
    button: Button,
    width: f32,
    disabled: bool,
    options: impl IntoIterator<Item = (String, Option<Icon>)>,
    selected: Option<usize>,
    choose: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let rows: Vec<_> = options
        .into_iter()
        .map(|(title, icon)| Row {
            title,
            icon,
            enabled: true,
        })
        .collect();
    Fixed {
        id: id.into(),
        width,
        disabled: disabled || rows.is_empty(),
        rows,
        divider: None,
        multi: None,
        selected,
        choose: Box::new(choose),
        button: Some(button),
    }
    .into_any_element()
}

// Multi-select keeps the menu and keyboard cursor in place across edits.
// The form owns the checked values, just like a regular single selection.
pub(in crate::shell) fn multi(
    id: &'static str,
    width: f32,
    disabled: bool,
    summary: String,
    options: impl IntoIterator<Item = (String, bool, bool)>,
    toggle: impl Fn(usize, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let (rows, checked): (Vec<_>, Vec<_>) = options
        .into_iter()
        .map(|(title, checked, enabled)| {
            (
                Row {
                    title,
                    enabled,
                    icon: None,
                },
                checked,
            )
        })
        .unzip();
    let disabled = disabled || rows.is_empty();
    frame(cx, width, disabled).child(Fixed {
        id: id.into(),
        width,
        disabled,
        rows,
        divider: None,
        selected: None,
        multi: Some((summary, checked)),
        choose: Box::new(toggle),
        button: None,
    })
}

type Choose = dyn Fn(usize, &mut Window, &mut App);

struct Row {
    title: String,
    enabled: bool,
    icon: Option<Icon>,
}

#[derive(IntoElement)]
struct Fixed {
    id: ElementId,
    width: f32,
    disabled: bool,
    rows: Vec<Row>,
    multi: Option<(String, Vec<bool>)>,
    divider: Option<usize>,
    selected: Option<usize>,
    choose: Box<Choose>,
    button: Option<Button>,
}

struct Placement {
    // Popup measures the vertical offset from the bottom of the trigger.
    offset: Pixels,
    list_height: Pixels,
    scroll_y: Pixels,
}

struct State {
    trigger: FocusHandle,
    list: FocusHandle,
    bounds: gpui::Bounds<Pixels>,
    open: Option<OpenMenu>,
    cursor: Option<usize>,
    scroll: ScrollHandle,
}

impl State {
    fn new(w: &mut Window, cx: &mut Context<Self>) -> Self {
        let list = cx.focus_handle();
        cx.on_blur(&list, w, |s, _, cx| s.close(cx)).detach();
        Self {
            trigger: cx.focus_handle(),
            list,
            bounds: Default::default(),
            open: None,
            cursor: None,
            scroll: ScrollHandle::new(),
        }
    }

    fn show(&mut self, cursor: Option<usize>, w: &mut Window, cx: &mut Context<Self>) {
        self.open = Some(OpenMenu::new(w, cx, |s, w, cx| {
            s.close(cx);
            s.trigger.focus(w, cx);
        }));
        self.cursor = cursor;
        self.scroll = ScrollHandle::new();
        self.list.focus(w, cx);
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if self.open.take().is_some() {
            cx.notify();
        }
    }

    fn step(&mut self, rows: &[Row], down: bool, cx: &mut Context<Self>) {
        let n = rows.len();
        let from = self.cursor.unwrap_or(if down { n - 1 } else { 0 });
        for step in 1..=n {
            let ix = if down {
                (from + step) % n
            } else {
                (from + n - step) % n
            };
            if rows[ix].enabled {
                self.cursor = Some(ix);
                self.scroll.scroll_to_item(ix);
                cx.notify();
                break;
            }
        }
    }
}

impl Fixed {
    fn placement(&self, field: gpui::Bounds<Pixels>, w: &Window) -> Placement {
        // Layout snaps each row individually at fractional display scales.
        let row = w.pixel_snap(px(ROW_HEIGHT));
        let inset = w.pixel_snap(px(INSET));
        let margin = px(WINDOW_MARGIN);
        let bottom = w.viewport_size().height - margin;
        let count = self.rows.len();
        let visible = count.min(MAX_ROWS);
        let menu_height = row * visible as f32 + inset * 2.;

        // Try each possible slot for the selected row (at most eight). Prefer
        // the middle, but allow the list to scroll to either end for alignment.
        if let Some(ix) = self.selected {
            let first = visible.saturating_sub(count - ix);
            let last = ix.min(visible - 1);
            let top = |slot: usize| field.center().y - inset - row * (slot as f32 + 0.5);
            if let Some(slot) = (first..=last)
                .filter(|&slot| top(slot) >= margin && top(slot) + menu_height <= bottom)
                .min_by_key(|&slot| slot.abs_diff(visible / 2))
            {
                return Placement {
                    offset: top(slot) - field.bottom(),
                    list_height: row * visible as f32,
                    scroll_y: -row * (ix - slot) as f32,
                };
            }
        }

        // Clamping an overlapping menu can put a different row under a stationary
        // pointer. Open beside the field instead, shrinking only if neither side fits.
        let gap = px(FIELD_GAP);
        let (above, space) = adjacent(field, w, menu_height);
        let space = space - inset * 2.;
        let visible = visible.min(((space / row) as usize).max(1));
        let list_height = row * visible as f32;
        let first = self
            .selected
            .unwrap_or(0)
            .saturating_sub(visible / 2)
            .min(count - visible);
        Placement {
            offset: if above {
                -field.size.height - gap - list_height - inset * 2.
            } else {
                gap
            },
            list_height,
            scroll_y: -row * first as f32,
        }
    }

    fn commit(&self, ix: usize, state: &Entity<State>, w: &mut Window, cx: &mut App) {
        if !self.rows.get(ix).is_some_and(|row| row.enabled) {
            return;
        }
        if self.multi.is_some() {
            (self.choose)(ix, w, cx);
            return;
        }
        state.update(cx, |s, cx| {
            s.close(cx);
            s.trigger.focus(w, cx);
        });
        if self.selected != Some(ix) {
            (self.choose)(ix, w, cx);
        }
    }

    fn menu(
        self: &Rc<Self>,
        state: &Entity<State>,
        list_height: Pixels,
        w: &mut Window,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let s = state.read(cx);
        let scroll = s.scroll.clone();
        let cursor = s.cursor;
        let up = self.clone();
        let down = self.clone();
        let confirm = self.clone();
        let handle = state.clone();
        let mut items = div()
            .id("choices")
            .flex()
            .flex_col()
            .max_h(list_height)
            .overflow_y_scroll()
            .track_scroll(&scroll);
        for (ix, row) in self.rows.iter().enumerate() {
            let active = cursor == Some(ix) && row.enabled;
            let checked = self
                .multi
                .as_ref()
                .map_or(self.selected == Some(ix), |(_, values)| values[ix]);
            let picker = self.clone();
            let handle = state.clone();
            items = items.child(
                div()
                    .id(ix)
                    .test_support()
                    .role(Role::ListBoxOption)
                    .aria_label(row.title.clone())
                    .aria_position_in_set(ix + 1)
                    .aria_size_of_set(self.rows.len())
                    .aria_selected(checked)
                    .flex_shrink_0()
                    .h(px(ROW_HEIGHT))
                    .when(self.divider == Some(ix), |d| {
                        d.border_t_1().border_color(cx.theme().sidebar_border)
                    })
                    .when(active, |d| d.aria_active_descendant())
                    .when(!row.enabled, |d| d.text_color(cx.theme().muted_foreground))
                    .child(option(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap_2()
                            .when(self.multi.is_some(), |d| {
                                d.child(
                                    div()
                                        .size(px(15.))
                                        .rounded(px(3.))
                                        .border_1()
                                        .border_color(if active {
                                            cx.theme().primary_foreground
                                        } else {
                                            cx.theme().muted_foreground
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .when(checked, |d| {
                                            d.child(Icon::new(IconName::Check).small())
                                        }),
                                )
                            })
                            .children(row.icon.clone())
                            .child(label(row.title.clone())),
                        active,
                        checked && self.multi.is_none(),
                        cx,
                    ))
                    .when(row.enabled, |d| {
                        d.cursor_pointer()
                            .on_hover(w.listener_for(state, move |s, over: &bool, _, cx| {
                                if *over && s.cursor != Some(ix) {
                                    s.cursor = Some(ix);
                                    cx.notify();
                                }
                            }))
                            .on_click(move |_, w, cx| picker.commit(ix, &handle, w, cx))
                    })
                    .a11y_disabled(!row.enabled),
            );
        }
        let mut keys = gpui::KeyContext::default();
        keys.add("Select");
        keys.add(CHOICE_CONTEXT);
        div()
            .id("popup-menu")
            .test_support()
            .role(Role::ListBox)
            .key_context(keys)
            .on_action(w.listener_for(state, |s, _: &Cancel, w, cx| {
                s.close(cx);
                s.trigger.focus(w, cx);
            }))
            .track_focus(&s.list)
            .popover_style(cx)
            .occlude()
            .min_w(px(self.width - 2.))
            .max_w(px(500.).min(w.viewport_size().width - px(WINDOW_MARGIN * 2.)))
            .p(px(INSET))
            .on_mouse_down(MouseButton::Left, |_, w, cx| {
                w.prevent_default();
                cx.stop_propagation();
            })
            .on_mouse_down_out(w.listener_for(state, |s, event, w, cx| {
                dismiss_trigger(event, s.bounds, &s.trigger, w, cx);
                s.close(cx);
            }))
            .on_action(w.listener_for(state, move |s, _: &SelectUp, _, cx| {
                s.step(&up.rows, false, cx)
            }))
            .on_action(w.listener_for(state, move |s, _: &SelectDown, _, cx| {
                s.step(&down.rows, true, cx)
            }))
            .on_action(move |_: &Confirm, w, cx| {
                if let Some(ix) = handle.read(cx).cursor {
                    confirm.commit(ix, &handle, w, cx);
                }
            })
            .child(items)
            .vertical_scrollbar(&scroll)
    }
}

impl gpui::RenderOnce for Fixed {
    fn render(mut self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = w.use_keyed_state((self.id.clone(), "fixed-choice"), cx, State::new);
        if self.disabled && state.read(cx).open.is_some() {
            state.update(cx, |s, cx| s.close(cx));
        }
        let s = state.read(cx);
        let open = s.open.is_some();
        let selected = self.selected;
        let (root, mut popup) = if let Some(button) = self.button.take() {
            let trigger = button
                .disabled(self.disabled)
                .track_focus(&s.trigger)
                .on_click(w.listener_for(&state, move |s, _, w, cx| s.show(selected, w, cx)))
                .on_prepaint({
                    let state = state.clone();
                    move |bounds, _, cx| state.update(cx, |s, _| s.bounds = bounds)
                });
            (
                None,
                Popup::new((self.id.clone(), "menu"), trigger).anchor(gpui::Anchor::TopRight),
            )
        } else {
            let current = self
                .multi
                .as_ref()
                .map(|(summary, _)| summary.clone())
                .or_else(|| selected.map(|ix| self.rows[ix].title.clone()))
                .unwrap_or_else(|| tr_format!("请选择", "Select…"));
            let root = Select::new(self.id.clone())
                .size_full()
                .disabled(self.disabled)
                .open(open)
                .focus_handle(&s.trigger)
                .accessibility_label(current.clone())
                .accessibility_value(current.clone())
                .on_open_change({
                    let state = state.clone();
                    move |open, w, cx| {
                        state.update(cx, |s, cx| {
                            if open {
                                s.show(selected, w, cx)
                            } else {
                                s.close(cx)
                            }
                        })
                    }
                });
            let trigger = field(current, self.disabled, &s.trigger, w, cx)
                .when(!self.disabled, |d| {
                    d.on_click(w.listener_for(&state, move |s, _, w, cx| s.show(selected, w, cx)))
                })
                .on_prepaint({
                    let state = state.clone();
                    move |bounds, _, cx| state.update(cx, |s, _| s.bounds = bounds)
                });
            (Some(root), Popup::new("fixed-menu", trigger).size_full())
        };
        if open {
            let placement = self.placement(s.bounds, w);
            let scroll = s.scroll.clone();
            popup = popup
                .offset(placement.offset)
                .on_position(move |_, _| {
                    // Set the initial offset before painting, then leave scrolling alone.
                    if scroll.bounds_for_item(0).is_none() {
                        scroll.set_offset(point(px(0.), placement.scroll_y));
                    }
                })
                .content(Rc::new(self).menu(&state, placement.list_height, w, cx));
        }
        match root {
            Some(root) => root.child(popup).into_any_element(),
            None => popup.into_any_element(),
        }
    }
}
