//! Shared presentation for fixed choices, editable fields and searchable lists.
use super::*;
use gpui_kit::component::{Size, menu::PopupMenu, select::Caret};
use gpui_kit::{self as gpui, Anchor, base::ElementExt};

pub(super) const ROW_HEIGHT: f32 = 34.;
pub(super) const ITEMS_HEIGHT: f32 = 8. * ROW_HEIGHT;
pub(super) const MAX_HEIGHT: f32 = ITEMS_HEIGHT + 8.;

pub(super) fn label(text: impl Into<gpui_kit::SharedString>) -> Div {
    div()
        .flex()
        .items_center()
        .min_w_0()
        .min_h(px(ROW_HEIGHT))
        .text_size(px(14.))
        .line_height(px(21.))
        .font_weight(inputs::BODY_WEIGHT)
        .child(text.into())
}

pub(super) fn option(name: &str) -> PopupMenuItem {
    let title = gpui_kit::SharedString::from(name.to_owned());
    PopupMenuItem::element(move |w, _| {
        // PopupMenu inserts a 0.125 rem gap between options.
        label(title.clone())
            .flex_1()
            .min_h(px(ROW_HEIGHT) - w.rem_size() * 0.125)
    })
    .accessibility_label(name.to_owned())
}

pub(super) fn above(bounds: gpui::Bounds<gpui::Pixels>, w: &Window, count: usize) -> bool {
    let needed = px((ROW_HEIGHT * count as f32).min(ITEMS_HEIGHT) + 20.);
    let below = w.viewport_size().height - bounds.bottom();
    below < needed && bounds.top() > below
}

// DropdownMenu clamps to the window edge without flipping. Pick the side
// from the last trigger bounds, leaving room for the active field.
#[derive(IntoElement)]
pub(super) struct Menu<F: Fn(PopupMenu) -> PopupMenu + 'static> {
    pub id: gpui::ElementId,
    pub trigger: Button,
    pub width: f32,
    pub count: usize,
    pub anchor: Anchor,
    pub build: F,
}

impl<F: Fn(PopupMenu) -> PopupMenu + 'static> gpui::RenderOnce for Menu<F> {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let side = w.use_keyed_state((self.id, "menu-side"), cx, |_, _| false);
        let anchor = if self.anchor == Anchor::TopRight && *side.read(cx) {
            Anchor::BottomRight
        } else {
            self.anchor
        };
        let trigger = self.trigger.on_prepaint(move |bounds, w, cx| {
            side.update(cx, |up, _| *up = above(bounds, w, self.count));
        });
        trigger.dropdown_menu_with_anchor(anchor, move |menu, _, _| {
            (self.build)(menu)
                .check_side(gpui_kit::component::Side::Right)
                .scrollable(true)
                .max_h(px(MAX_HEIGHT))
                .min_w(px(self.width - 2.))
        })
    }
}

// Match the built-in Select, including its light and dark theme colours.
pub(super) fn caret(cx: &App) -> Caret {
    Caret::new(Size::Medium).text_color(cx.theme().muted_foreground)
}

pub(super) fn arrow_button(id: &'static str, cx: &App) -> Button {
    // Extend the suffix hit area to the input border. This also anchors
    // an editable ASR menu to the field edge, not the inset caret.
    let inset = Size::Medium.input_px();
    Button::new(id)
        .ghost()
        .compact()
        .h(px(20.))
        .w(inset * 2. + cx.theme().font_size)
        .mr(-inset)
        .p_0()
        .child(caret(cx))
}

// The button clips tall children and replaces its own hover style.
// Paint the border outside it so the whole ring remains visible.
pub(super) fn frame(cx: &App, width: f32, disabled: bool) -> Div {
    div()
        .flex()
        .w(px(width))
        .h(px(28.))
        .rounded(px(6.))
        .border_1()
        .border_color(cx.theme().input)
        .bg(cx.theme().background)
        .when(!disabled, |d| {
            d.hover(|s| s.border_color(cx.theme().primary))
        })
}
pub(super) fn trigger(
    cx: &App,
    id: impl Into<gpui_kit::ElementId>,
    width: f32,
    title: String,
    disabled: bool,
) -> Button {
    Button::new(id)
        .ghost()
        .compact()
        .accessibility_label(title.clone())
        .disabled(disabled)
        .w(px(width - 2.))
        .h_full()
        .px(px(10.))
        .py_0()
        .rounded(px(5.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(inputs::FONT))
                .font_weight(inputs::BODY_WEIGHT)
                .line_height(px(19.5))
                .text_color(
                    cx.theme()
                        .foreground
                        .opacity(if disabled { 0.4 } else { 0.88 }),
                )
                .child(title),
        )
        .child(caret(cx))
}
