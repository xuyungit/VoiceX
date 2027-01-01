//! Shared presentation for fixed choices, editable fields and searchable lists.
use super::*;
use gpui_kit::component::{IconName, Size, ThemeStyled, select::Caret};
use gpui_kit::{self as gpui, TestSupportExt, base::ElementExt};

mod fixed;
pub(super) use fixed::{button_picker, fixed, grouped, multi};

pub(super) const CHOICE_CONTEXT: &str = "FixedChoiceList";
const ROW_HEIGHT: f32 = 34.;
const MAX_ROWS: usize = 8;
pub(super) const INSET: f32 = 4.;
const WINDOW_MARGIN: f32 = 8.;
pub(super) const FIELD_GAP: f32 = 4.;
const TEXT_INSET: f32 = 10.;

pub(super) fn list_height(count: usize, w: &Window) -> gpui::Pixels {
    w.pixel_snap(px(ROW_HEIGHT)) * count.clamp(1, MAX_ROWS) as f32 + px(2. * INSET)
}

// Moving the window without changing its content size leaves the menu open.
fn on_resize<T: 'static>(
    w: &mut Window,
    cx: &Context<T>,
    dismiss: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> gpui::Subscription {
    let size = w.viewport_size();
    cx.observe_window_bounds(w, move |state, w, cx| {
        if w.viewport_size() != size {
            dismiss(state, w, cx);
        }
    })
}

pub(super) fn dismiss_commands_on_resize(
    w: &mut Window,
    cx: &mut Context<gpui::component::menu::PopupMenu>,
) {
    let resize = on_resize(w, cx, |_, _, cx| cx.emit(gpui::DismissEvent));
    cx.on_release(move |_, _| drop(resize)).detach();
}

pub(super) struct OpenMenu {
    _context: gpui::base::DeferredPopover,
    _resize: gpui::Subscription,
}

impl OpenMenu {
    pub(super) fn new<T: 'static>(
        w: &mut Window,
        cx: &mut Context<T>,
        dismiss: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
    ) -> Self {
        Self {
            _context: gpui::base::GlobalState::register_deferred_popover(cx),
            _resize: on_resize(w, cx, dismiss),
        }
    }
}

pub(super) fn label(text: impl Into<gpui::SharedString>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_size(px(inputs::FONT))
        .font_weight(inputs::BODY_WEIGHT)
        .line_height(px(19.5))
        .child(text.into())
}

pub(super) fn field(
    text: impl Into<gpui::SharedString>,
    disabled: bool,
    focus: &gpui::FocusHandle,
    w: &Window,
    cx: &App,
) -> gpui::Stateful<Div> {
    div()
        .id("field")
        .size_full()
        .flex()
        .items_center()
        .px(px(TEXT_INSET))
        .gap_1()
        .rounded(px(5.))
        .when(!disabled, |d| {
            d.cursor_pointer()
                .when(focus.is_focused(w) && w.last_input_was_keyboard(), |d| {
                    d.focus_ring_style(w, cx)
                })
        })
        .child(
            label(text).text_color(cx.theme().foreground.opacity(if disabled {
                0.4
            } else {
                0.88
            })),
        )
        .child(caret(cx))
}

// Keep the whole row clickable. Only the inner 26px carry the highlight.
pub(super) fn option(label: impl IntoElement, active: bool, checked: bool, cx: &App) -> Div {
    div().py(px(INSET)).child(
        div()
            .id(if active {
                "choice-highlight"
            } else {
                "choice-fill"
            })
            .test_support()
            .flex()
            .items_center()
            .h(px(ROW_HEIGHT - INSET * 2.))
            .px(px(TEXT_INSET - INSET))
            .gap_2()
            .rounded(px(5.))
            .when(active, |d| {
                d.bg(cx.theme().primary)
                    .text_color(cx.theme().primary_foreground)
            })
            .child(label)
            .when(checked, |d| d.child(Icon::new(IconName::Check).small())),
    )
}

// Handle a second press on the trigger during outside-click capture. Otherwise
// the button's click handler opens the popup again on mouse-up.
pub(super) fn dismiss_trigger(
    event: &gpui::MouseDownEvent,
    bounds: gpui::Bounds<gpui::Pixels>,
    trigger: &gpui::FocusHandle,
    w: &mut Window,
    cx: &mut App,
) {
    if event.button == gpui::MouseButton::Left && bounds.contains(&event.position) {
        cx.stop_propagation();
        w.prevent_default();
        trigger.focus(w, cx);
    }
}

// Leave the trigger accessible even when neither side fits the whole list.
pub(super) fn adjacent(
    bounds: gpui::Bounds<gpui::Pixels>,
    w: &Window,
    preferred: gpui::Pixels,
) -> (bool, gpui::Pixels) {
    let reserve = px(FIELD_GAP + WINDOW_MARGIN);
    let above = bounds.top() - reserve;
    let below = w.viewport_size().height - bounds.bottom() - reserve;
    if below < preferred && above > below {
        (true, above)
    } else {
        (false, below)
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
