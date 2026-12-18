use std::{
    cell::RefCell,
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui_kit::{
    AnyElement, App, Bounds, BoxShadow, ContentMask, DispatchPhase, Element, ElementId, EntityId,
    GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId, IntoElement, LayoutId,
    ListAlignment, ListOffset, ListState, Pixels, ScrollDelta, ScrollEvent, Style, TestSupportExt,
    Window,
    base::{
        ScrollBounce, Scrollbar, ScrollbarAxis, ScrollbarMode,
        animation::ease_out_cubic,
        motion::{Transition, transition},
    },
    component::{ActiveTheme, Icon, Sizable},
    div, list, point,
    prelude::*,
    px, rgb, rgba,
};

use super::icons;
use crate::i18n::tr;

const LIST_OVERDRAW: Pixels = px(320.);
const TOP_PILL_THRESHOLD: Pixels = px(280.);
const HAIRLINE_THRESHOLD: Pixels = px(4.);
const TOP_PILL_TRANSITION: Duration = Duration::from_millis(200);
const HAIRLINE_TRANSITION: Duration = Duration::from_millis(160);
const WHEEL_TAU_SECS: f32 = 0.048;
const WHEEL_SNAP_PX: f32 = 0.45;
const WHEEL_BOOST_WINDOW: Duration = Duration::from_millis(120);
const WHEEL_MAX_BOOST: f32 = 1.55;
const TO_TOP_MIN_DURATION: Duration = Duration::from_millis(300);
const TO_TOP_MAX_DURATION: Duration = Duration::from_millis(520);
const TO_TOP_MAX_DISTANCE: f32 = 4500.0;
const PAGE_SCROLL_DURATION: Duration = Duration::from_millis(210);
const MIN_DT_SECS: f32 = 1.0 / 240.0;
const MAX_DT_SECS: f32 = 1.0 / 20.0;

#[derive(Clone, Debug)]
enum ActiveAnimation {
    /// Non-linear cubic ease-out to the top of the list. Uses live remaining
    /// distance scaling so newly measured rows above the viewport never stall
    /// or jump the landing.
    ToTop {
        started_at: Instant,
        duration: Duration,
        last_progress: f32,
        last_anchor: ListOffset,
    },
    /// Smooth cubic ease-out for keyboard jumps (PageUp / PageDown / End).
    ToOffset {
        started_at: Instant,
        duration: Duration,
        from_y: f32,
        target_y: f32,
        last_anchor: ListOffset,
    },
    /// C1-continuous exponential ease-out for notched physical mouse wheels
    /// (Windows WM_MOUSEWHEEL and external mice on macOS). Consecutive notches
    /// accumulate seamlessly without restarting a timer.
    Wheel {
        remaining_px: f32,
        last_tick_at: Instant,
        last_notch_at: Instant,
        streak: u8,
        last_anchor: ListOffset,
    },
}

fn anchor_changed(actual: ListOffset, expected: ListOffset) -> bool {
    actual.item_ix != expected.item_ix
        || (f32::from(actual.offset_in_item) - f32::from(expected.offset_in_item)).abs() > 2.0
}

#[derive(Default)]
struct MotionState {
    animation: Option<ActiveAnimation>,
}

impl MotionState {
    fn cancel(&mut self) {
        self.animation = None;
    }

    fn set_last_anchor(&mut self, anchor: ListOffset) {
        match &mut self.animation {
            Some(ActiveAnimation::ToTop { last_anchor, .. })
            | Some(ActiveAnimation::ToOffset { last_anchor, .. })
            | Some(ActiveAnimation::Wheel { last_anchor, .. }) => *last_anchor = anchor,
            None => {}
        }
    }

    fn start_to_top(&mut self, current_y: f32, anchor: ListOffset, now: Instant) {
        if current_y <= 0.5 {
            self.animation = None;
            return;
        }
        let ratio = (current_y / TO_TOP_MAX_DISTANCE).clamp(0.0, 1.0);
        let min_ms = TO_TOP_MIN_DURATION.as_secs_f32() * 1000.0;
        let max_ms = TO_TOP_MAX_DURATION.as_secs_f32() * 1000.0;
        let duration = Duration::from_secs_f32((min_ms + (max_ms - min_ms) * ratio) / 1000.0);
        self.animation = Some(ActiveAnimation::ToTop {
            started_at: now,
            duration,
            last_progress: 0.0,
            last_anchor: anchor,
        });
    }

    fn start_to_offset(
        &mut self,
        from_y: f32,
        target_y: f32,
        anchor: ListOffset,
        duration: Duration,
        now: Instant,
    ) {
        if (target_y - from_y).abs() <= 0.5 {
            self.animation = None;
            return;
        }
        self.animation = Some(ActiveAnimation::ToOffset {
            started_at: now,
            duration,
            from_y,
            target_y,
            last_anchor: anchor,
        });
    }

    fn push_wheel_delta(&mut self, delta_px: f32, anchor: ListOffset, now: Instant) {
        if delta_px.abs() <= f32::EPSILON {
            return;
        }
        match &mut self.animation {
            Some(ActiveAnimation::Wheel {
                remaining_px,
                last_tick_at,
                last_notch_at,
                streak,
                last_anchor,
            }) => {
                // Reverse direction immediately discards stale momentum.
                if remaining_px.signum() != delta_px.signum() {
                    *remaining_px = 0.0;
                    *streak = 0;
                }
                let rapid = now.saturating_duration_since(*last_notch_at) <= WHEEL_BOOST_WINDOW;
                *streak = if rapid {
                    streak.saturating_add(1).min(6)
                } else {
                    0
                };
                let boost = wheel_boost(*streak);
                *remaining_px += delta_px * boost;
                *last_notch_at = now;
                *last_tick_at = now;
                *last_anchor = anchor;
            }
            _ => {
                self.animation = Some(ActiveAnimation::Wheel {
                    remaining_px: delta_px,
                    last_tick_at: now,
                    last_notch_at: now,
                    streak: 0,
                    last_anchor: anchor,
                });
            }
        }
    }

    /// Advance the active animation to `now`, returning `(next_y, keep_animating, snap_to_top)`.
    fn advance(
        &mut self,
        current_y: f32,
        max_y: f32,
        current_anchor: ListOffset,
        now: Instant,
    ) -> Option<(f32, bool, bool)> {
        let animation = self.animation.as_mut()?;
        match animation {
            ActiveAnimation::ToTop {
                started_at,
                duration,
                last_progress,
                last_anchor,
            } => {
                if anchor_changed(current_anchor, *last_anchor) {
                    self.animation = None;
                    return None;
                }
                let t = (now.saturating_duration_since(*started_at).as_secs_f32()
                    / duration.as_secs_f32())
                .clamp(0.0, 1.0);
                if t >= 1.0 || current_y <= 0.5 {
                    self.animation = None;
                    return Some((0.0, false, true));
                }
                let prev_rem = cubic_remaining(*last_progress);
                let next_rem = cubic_remaining(t);
                let next_y = if prev_rem > f32::EPSILON {
                    (current_y * (next_rem / prev_rem)).clamp(0.0, max_y)
                } else {
                    0.0
                };
                *last_progress = t;
                Some((next_y, true, false))
            }
            ActiveAnimation::ToOffset {
                started_at,
                duration,
                from_y,
                target_y,
                last_anchor,
            } => {
                if anchor_changed(current_anchor, *last_anchor) {
                    self.animation = None;
                    return None;
                }
                let clamped_target = target_y.clamp(0.0, max_y);
                let t = (now.saturating_duration_since(*started_at).as_secs_f32()
                    / duration.as_secs_f32())
                .clamp(0.0, 1.0);
                if t >= 1.0 {
                    self.animation = None;
                    return Some((clamped_target, false, clamped_target <= 0.5));
                }
                let eased = ease_out_cubic(t);
                let next_y = (*from_y + (clamped_target - *from_y) * eased).clamp(0.0, max_y);
                Some((next_y, true, false))
            }
            ActiveAnimation::Wheel {
                remaining_px,
                last_tick_at,
                last_anchor,
                ..
            } => {
                if anchor_changed(current_anchor, *last_anchor) {
                    self.animation = None;
                    return None;
                }
                let dt = now
                    .saturating_duration_since(*last_tick_at)
                    .as_secs_f32()
                    .clamp(MIN_DT_SECS, MAX_DT_SECS);
                *last_tick_at = now;
                let factor = 1.0 - (-dt / WHEEL_TAU_SECS).exp();
                let step = *remaining_px * factor;
                let raw_next = current_y + step;
                let next_y = raw_next.clamp(0.0, max_y);
                *remaining_px -= step;

                let hit_boundary = (next_y <= 0.0 && *remaining_px < 0.0)
                    || (next_y >= max_y && *remaining_px > 0.0);
                if hit_boundary || remaining_px.abs() <= WHEEL_SNAP_PX {
                    let final_y = if hit_boundary {
                        next_y
                    } else {
                        (next_y + *remaining_px).clamp(0.0, max_y)
                    };
                    self.animation = None;
                    return Some((final_y, false, final_y <= 0.5));
                }
                Some((next_y, true, false))
            }
        }
    }
}

fn cubic_remaining(t: f32) -> f32 {
    let inv = (1.0 - t.clamp(0.0, 1.0)).max(0.0);
    inv * inv * inv
}

fn should_animate_to_top(current_y: f32, reduce_motion: bool, remote_session: bool) -> bool {
    // Windows Remote Desktop can disable all client-area effects for the session.
    // Keep explicit back-to-top navigation smooth there, like the custom HUD.
    current_y > 0.5 && (!reduce_motion || remote_session)
}

fn wheel_boost(streak: u8) -> f32 {
    (1.0 + streak as f32 * 0.11).min(WHEEL_MAX_BOOST)
}

/// Shared virtual-list scroll controller for History tabs («全部听写» & «修改记录»).
///
/// Handles height hints so the scrollbar thumb stays proportional from frame 1,
/// macOS bounce + Windows/mouse smooth non-linear wheel easing, auto-hide
/// window-edge scrollbar, top scroll hairline, and the top «回到最新» pill.
pub(super) struct HistoryScroller {
    list: ListState,
    estimated_row_height: Pixels,
    hint_pending: bool,
    motion: Rc<RefCell<MotionState>>,
}

impl HistoryScroller {
    pub(super) fn new(estimated_row_height: Pixels) -> Self {
        Self {
            list: ListState::new(0, ListAlignment::Top, LIST_OVERDRAW),
            estimated_row_height,
            hint_pending: true,
            motion: Rc::new(RefCell::new(MotionState::default())),
        }
    }

    pub(super) fn logical_scroll_top(&self) -> ListOffset {
        self.list.logical_scroll_top()
    }

    pub(super) fn item_count(&self) -> usize {
        self.list.item_count()
    }

    pub(super) fn scroll_to(&self, offset: ListOffset) {
        self.motion.borrow_mut().cancel();
        self.list.scroll_to(offset);
    }

    pub(super) fn remeasure(&self) {
        self.list.remeasure();
    }

    pub(super) fn reset(&mut self, count: usize) {
        self.motion.borrow_mut().cancel();
        if self.hint_pending {
            self.list.reset(count);
        } else {
            self.list
                .reset_with_uniform_height(count, self.estimated_row_height);
        }
    }

    pub(super) fn splice(&mut self, old_range: Range<usize>, count: usize) {
        let added_below = count > old_range.len()
            && old_range
                .start
                .checked_sub(1)
                .is_some_and(|before| self.list.item_is_below_viewport(before) != Some(false));
        self.list.splice(old_range, count);
        if !self.hint_pending && added_below {
            let _ = self
                .list
                .clone()
                .with_uniform_item_height(self.estimated_row_height);
        }
    }

    pub(super) fn scroll_top_px(&self) -> Pixels {
        (-self.list.scroll_px_offset_for_scrollbar().y).max(px(0.))
    }

    pub(super) fn max_scroll_px(&self) -> Pixels {
        self.list.max_offset_for_scrollbar().y.max(px(0.))
    }

    pub(super) fn scroll_to_top(&self, view_id: EntityId, window: &mut Window, cx: &App) {
        let current = f32::from(self.scroll_top_px());
        if !should_animate_to_top(
            current,
            cx.reduce_motion(),
            crate::platform::is_remote_session(),
        ) {
            self.motion.borrow_mut().cancel();
            self.list.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
            return;
        }
        self.motion.borrow_mut().start_to_top(
            current,
            self.list.logical_scroll_top(),
            cx.background_executor().now(),
        );
        schedule_frame(view_id, window);
    }

    pub(super) fn scroll_to_end(&self, view_id: EntityId, window: &mut Window, cx: &App) {
        let current = f32::from(self.scroll_top_px());
        let max_y = f32::from(self.max_scroll_px());
        if max_y <= current + 0.5 || cx.reduce_motion() {
            self.motion.borrow_mut().cancel();
            self.list.scroll_to_end();
            return;
        }
        self.motion.borrow_mut().start_to_offset(
            current,
            max_y,
            self.list.logical_scroll_top(),
            TO_TOP_MIN_DURATION,
            cx.background_executor().now(),
        );
        schedule_frame(view_id, window);
    }

    pub(super) fn scroll_page(
        &self,
        direction: f32,
        view_id: EntityId,
        window: &mut Window,
        cx: &App,
    ) {
        let viewport_h = f32::from(self.list.viewport_bounds().size.height);
        let max_y = f32::from(self.max_scroll_px());
        if viewport_h <= 0.0 || max_y <= 0.0 {
            return;
        }
        let current = f32::from(self.scroll_top_px());
        let delta = direction * (viewport_h * 0.85).max(120.0);
        let target = (current + delta).clamp(0.0, max_y);
        if (target - current).abs() <= 0.5 {
            return;
        }
        if cx.reduce_motion() {
            self.motion.borrow_mut().cancel();
            self.list
                .set_offset_from_scrollbar(point(px(0.), px(-target)));
            return;
        }
        self.motion.borrow_mut().start_to_offset(
            current,
            target,
            self.list.logical_scroll_top(),
            PAGE_SCROLL_DURATION,
            cx.background_executor().now(),
        );
        schedule_frame(view_id, window);
    }

    /// Advance frame-driven smooth scrolling and lazily apply the initial uniform
    /// height hint once the list has completed its first width layout.
    pub(super) fn tick(&mut self, view_id: EntityId, window: &mut Window, cx: &App) {
        if self.hint_pending && self.list.viewport_bounds().size.width > px(0.) {
            self.hint_pending = false;
            if self.list.item_count() > 0 {
                let _ = self
                    .list
                    .clone()
                    .with_uniform_item_height(self.estimated_row_height);
            }
        }

        if self.list.is_scrollbar_dragging() {
            self.motion.borrow_mut().cancel();
            return;
        }

        let current_y = f32::from(self.scroll_top_px());
        let max_y = f32::from(self.max_scroll_px());
        let current_anchor = self.list.logical_scroll_top();
        let result = self.motion.borrow_mut().advance(
            current_y,
            max_y,
            current_anchor,
            cx.background_executor().now(),
        );
        if let Some((next_y, keep_animating, snap_to_top)) = result {
            if snap_to_top {
                self.list.scroll_to(ListOffset {
                    item_ix: 0,
                    offset_in_item: px(0.),
                });
            } else {
                self.list
                    .set_offset_from_scrollbar(point(px(0.), px(-next_y)));
            }
            self.motion
                .borrow_mut()
                .set_last_anchor(self.list.logical_scroll_top());
            if keep_animating {
                schedule_frame(view_id, window);
            }
        }
    }

    /// Render the scrolled hairline separator + full-width virtualized list +
    /// macOS bounce + smooth mouse-wheel easing + auto-hide window-edge scrollbar
    /// + top-centered «回到最新» pill.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render(
        &mut self,
        id: &'static str,
        view_id: EntityId,
        allow_back_to_top: bool,
        allow_wheel_smoothing: bool,
        render_item: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static,
        on_back_to_top: impl Fn(&mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut App,
    ) -> gpui_kit::Div {
        self.tick(view_id, window, cx);

        let root_id: ElementId = id.into();
        let scroll_top = self.scroll_top_px();
        let scrolled = scroll_top > HAIRLINE_THRESHOLD;
        let show_pill = allow_back_to_top && scroll_top > TOP_PILL_THRESHOLD;

        let hairline_opacity = transition(
            (root_id.clone(), "scroll-hairline"),
            if scrolled { 1.0_f32 } else { 0.0_f32 },
            Transition::new(HAIRLINE_TRANSITION),
            window,
            cx,
        );
        let pill_visibility = transition(
            (root_id.clone(), "back-to-top-pill"),
            if show_pill { 1.0_f32 } else { 0.0_f32 },
            Transition::new(TOP_PILL_TRANSITION).ease(ease_out_cubic),
            window,
            cx,
        );

        let list_state = self.list.clone();
        let motion = self.motion.clone();

        let list_el = list(list_state.clone(), render_item).size_full().min_h_0();
        let bounced = ScrollBounce::new((root_id.clone(), "bounce"), &list_state, list_el)
            .on_scroll({
                let motion = motion.clone();
                move |_, cx| {
                    motion.borrow_mut().cancel();
                    cx.notify(view_id);
                }
            });

        let smoothed = SmoothWheelLayer {
            list: list_state.clone(),
            motion,
            view_id,
            enabled: allow_wheel_smoothing,
            child: bounced.into_any_element(),
        };

        let scrollbar = div().absolute().inset_0().child(
            Scrollbar::vertical(&list_state)
                .id((root_id.clone(), "scrollbar"))
                .axis(ScrollbarAxis::Vertical)
                .mode(ScrollbarMode::Hover)
                .viewport_from_layout(),
        );

        let theme = cx.theme();
        let dark = theme.is_dark();
        let pill_bg = if dark {
            theme.popover.opacity(0.94)
        } else {
            Hsla::from(rgb(0xffffff)).opacity(0.94)
        };
        let pill_hover_bg = if dark {
            Hsla::from(rgb(0x35373e))
        } else {
            theme.group_box
        };
        let pill_border: Hsla = if dark {
            rgba(0xffffff1a).into()
        } else {
            rgba(0x00000018).into()
        };
        let pill_shadow = if dark {
            BoxShadow {
                offset: point(px(0.), px(4.)),
                blur_radius: px(16.),
                spread_radius: px(0.),
                color: rgba(0x00000066).into(),
                inset: false,
            }
        } else {
            BoxShadow {
                offset: point(px(0.), px(2.)),
                blur_radius: px(10.),
                spread_radius: px(0.),
                color: rgba(0x00000018).into(),
                inset: false,
            }
        };

        let mut viewport = div()
            .id((root_id, "viewport"))
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(smoothed)
            .child(scrollbar);

        if pill_visibility > 0.01 {
            let offset_y = px(10.) - px(8.) * (1.0 - pill_visibility);
            let pill = div()
                .id(format!("{id}-back-to-top"))
                .role(gpui_kit::Role::Button)
                .aria_label(tr("回到最新"))
                .h(px(28.))
                .px(px(12.))
                .rounded_full()
                .flex()
                .items_center()
                .gap(px(5.))
                .bg(pill_bg)
                .border_1()
                .border_color(pill_border)
                .shadow(vec![pill_shadow])
                .text_size(px(12.))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(theme.foreground)
                .opacity(pill_visibility)
                .when(show_pill, |d| {
                    d.occlude()
                        .cursor_pointer()
                        .hover(move |s| s.bg(pill_hover_bg))
                        .on_click(move |_, w, cx| {
                            cx.stop_propagation();
                            on_back_to_top(w, cx);
                        })
                })
                .child(Icon::default().data(icons::ARROW_UP).with_size(px(12.)))
                .child(tr("回到最新"))
                .test_support();

            viewport = viewport.child(
                div()
                    .absolute()
                    .top(offset_y)
                    .left_0()
                    .right_0()
                    .px(px(32.))
                    .child(
                        div()
                            .w_full()
                            .max_w(px(1080.))
                            .flex()
                            .justify_center()
                            .child(pill),
                    ),
            );
        }

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                div()
                    .h(px(1.))
                    .w_full()
                    .flex_shrink_0()
                    .bg(theme.sidebar_border)
                    .opacity(hairline_opacity),
            )
            .child(viewport)
    }
}

fn schedule_frame(view_id: EntityId, window: &Window) {
    // Schedule via `on_next_frame` instead of `window.request_animation_frame()`,
    // because the latter calls `window.current_view()` which panics outside
    // prepaint/paint (e.g. inside `on_click` or keystroke observers).
    window.on_next_frame(move |_, cx| cx.notify(view_id));
}

/// Intercepts discrete notched mouse-wheel `ScrollDelta::Lines` events on the
/// history list and feeds them into the C1-continuous exponential ease-out
/// wheel animator, while passing pixel/trackpad scrolling straight through to
/// `ScrollBounce` untouched.
struct SmoothWheelLayer {
    list: ListState,
    motion: Rc<RefCell<MotionState>>,
    view_id: EntityId,
    enabled: bool,
    child: AnyElement,
}

impl Element for SmoothWheelLayer {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let child_id = self.child.request_layout(window, cx);
        let mut style = Style::default();
        style.size.width = gpui_kit::relative(1.0).into();
        style.size.height = gpui_kit::relative(1.0).into();
        (window.request_layout(style, [child_id], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let hitbox = window.with_content_mask(Some(ContentMask { bounds }), |window| {
            window.insert_hitbox(bounds, HitboxBehavior::Normal)
        });
        self.child.prepaint(window, cx);
        hitbox
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        // Register Capture listener before painting children so discrete line-wheel
        // notches are smoothed before ScrollBounce snaps them, while pixel deltas
        // (macOS trackpad / Windows precision touchpad) cancel any wheel animation
        // and pass straight through to ScrollBounce.
        let hitbox_id = hitbox.id;
        let list = self.list.clone();
        let motion = self.motion.clone();
        let enabled = self.enabled;
        let view_id = self.view_id;
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture || !hitbox_id.should_handle_scroll(window) {
                return;
            }
            match event.delta {
                ScrollDelta::Lines(lines)
                    if enabled
                        && !cx.reduce_motion()
                        && lines.y != 0.0
                        && lines.x.abs() <= lines.y.abs() =>
                {
                    let max_y = f32::from(list.max_offset_for_scrollbar().y.max(px(0.)));
                    if max_y <= 0.0 {
                        return;
                    }
                    // Positive lines.y scrolls up (decreases scroll_top_y).
                    let line_px = f32::from(window.line_height()).max(20.0);
                    let delta_y = -(lines.y * line_px);
                    let current_y =
                        f32::from((-list.scroll_px_offset_for_scrollbar().y).max(px(0.)));
                    if (current_y <= 0.0 && delta_y < 0.0) || (current_y >= max_y && delta_y > 0.0)
                    {
                        motion.borrow_mut().cancel();
                        return;
                    }
                    motion.borrow_mut().push_wheel_delta(
                        delta_y,
                        list.logical_scroll_top(),
                        cx.background_executor().now(),
                    );
                    cx.stop_propagation();
                    cx.notify(view_id);
                }
                ScrollDelta::Pixels(_) => {
                    motion.borrow_mut().cancel();
                }
                _ => {}
            }
        });

        self.child.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn return_motion_respects_local_preference_and_remote_navigation() {
        assert!(should_animate_to_top(600.0, false, false));
        assert!(!should_animate_to_top(600.0, true, false));
        assert!(should_animate_to_top(600.0, true, true));
        assert!(!should_animate_to_top(0.0, true, true));
    }
}
