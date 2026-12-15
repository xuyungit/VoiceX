//! GPUI host for the original macOS drag-to-authorize flow.
#[path = "../../../src-tauri/src/permissions/guide_native.rs"]
mod native;

use crate::{
    Bus, Event, Lab,
    general::Action,
    i18n::tr,
    permissions::{self, PermissionKind, PermissionState},
    platform::{macos::extract_ns_window, window::hide_window_to_tray},
};
use gpui_kit::{
    App, Bounds, Context, FontWeight, Image, ImageFormat, MouseButton, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
    component::{
        ActiveTheme,
        button::{Button, ButtonVariants},
    },
    div, img,
    prelude::*,
    px, size,
};
use native::{DRAG_ICON, HEIGHT, Rect, WIDTH};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSScreen, NSWindowCollectionBehavior, NSWindowStyleMask};
use objc2_foundation::NSPoint;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

pub struct Guide {
    bus: Bus,
    kind: PermissionKind,
    icon: Arc<Image>,
    hint: &'static str,
}

// Core Graphics uses a top-left origin, AppKit uses bottom-left relative
// to the primary display. Keep coordinates in points even on mixed-DPI Macs.
fn position(w: &Window, target: Option<Rect>) {
    let Some(panel) = extract_ns_window(w) else {
        return;
    };
    let displays = NSScreen::screens(MainThreadMarker::new().unwrap());
    let Some(primary) = displays.iter().next() else {
        return;
    };
    let top = primary.frame().size.height;
    let screens = displays
        .iter()
        .map(|screen| {
            let frame = screen.frame();
            Rect {
                x: frame.origin.x,
                y: top - frame.origin.y - frame.size.height,
                width: frame.size.width,
                height: frame.size.height,
            }
        })
        .collect::<Vec<_>>();
    if let Some((x, y)) = native::origin(&screens, target) {
        panel.setFrameTopLeftPoint(NSPoint::new(x, top - y));
        panel.orderFrontRegardless();
    }
}

impl Lab {
    pub fn open_guide(&mut self, kind: PermissionKind, cx: &mut App) {
        self.guide_request += 1;
        let request = self.guide_request;
        if let Some(handle) = self.guide.take() {
            let _ = handle.update(cx, |_, w, _| w.remove_window());
        }
        let tx = self.bus.clone();
        let close = tx.clone();
        let _ = self.main.update(cx, |_, w, _| hide_window_to_tray(w));
        let opening = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(WIDTH as f32), px(HEIGHT as f32)),
                    cx,
                ))),
                titlebar: None,
                focus: false,
                show: false,
                kind: WindowKind::PopUp,
                is_movable: false,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            move |w, cx| {
                if let Some(panel) = extract_ns_window(w) {
                    panel.setStyleMask(
                        NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                    );
                    panel.setHidesOnDeactivate(false);
                    panel.setCollectionBehavior(
                        NSWindowCollectionBehavior::CanJoinAllSpaces
                            | NSWindowCollectionBehavior::FullScreenAuxiliary
                            | NSWindowCollectionBehavior::IgnoresCycle,
                    );
                    panel.setHasShadow(false);
                    panel.setLevel(3);
                }
                let bus = close.clone();
                w.on_window_should_close(cx, move |_, _| {
                    let _ = close.try_send(Event::Show);
                    false
                });
                cx.new(|_| Guide::new(bus, kind))
            },
        );
        cx.spawn(async move |cx| {
            let result = opening.await.map_err(|e| e.to_string());
            let handle = result.as_ref().ok().copied();
            let _ = tx.try_send(Event::General(Action::GuideOpened(request, result)));
            let Some(handle) = handle else { return };
            let start = Instant::now();
            let mut shown = false;
            let mut previous = None;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                let (granted, target) = cx
                    .background_executor()
                    .spawn(async move {
                        (
                            permissions::state(kind) == PermissionState::Granted,
                            objc2::rc::autoreleasepool(|_| native::system_settings_frame()),
                        )
                    })
                    .await;
                let updated = handle.update(cx, |_, w, _| {
                    if granted {
                        let _ = tx.try_send(Event::Show);
                    } else if (target.is_some() && target != previous)
                        || (!shown && start.elapsed() >= Duration::from_secs(3))
                    {
                        position(w, target);
                        previous = target;
                        shown = true;
                    }
                });
                if updated.is_err() || granted {
                    break;
                }
            }
        })
        .detach();
    }
}

impl Guide {
    fn new(bus: Bus, kind: PermissionKind) -> Self {
        let hint = if native::app_path().1 {
            "已在列表中？打开它的开关即可。如果开关已打开但不起作用，请用“−”移除后重新拖入。"
        } else {
            "开发版请为启动 VoiceX Lab 的终端授权。"
        };
        Self {
            bus,
            kind,
            hint,
            icon: Arc::new(Image::from_bytes(ImageFormat::Png, DRAG_ICON.to_vec())),
        }
    }

    fn drag(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let (path, bundle) = native::app_path();
        if !bundle {
            return;
        }
        let (done, result) = async_channel::bounded(1);
        let started = drag::start_drag(
            w,
            drag::DragItem::Files(vec![path]),
            drag::Image::Raw(DRAG_ICON.to_vec()),
            move |outcome, _| {
                if matches!(outcome, drag::DragResult::Dropped) {
                    let _ = done.try_send(());
                }
            },
            drag::Options::default(),
        );
        if let Err(e) = started {
            log::warn!("Permission guide drag failed: {e}");
            self.hint = "未能开始拖动。请点系统设置中的“+”选择 VoiceX Lab。";
            cx.notify();
            return;
        }
        cx.spawn(async move |view, cx| {
            if result.recv().await.is_ok() {
                let _ = view.update(cx, |view, cx| {
                    view.hint = "如系统要求，请用触控 ID 或密码确认，并确保开关已打开。";
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

impl Render for Guide {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tx = self.bus.clone();
        let theme = cx.theme();
        let accent = theme.primary;
        let title = match self.kind {
            PermissionKind::Accessibility => tr("把 VoiceX Lab 拖到“辅助功能”列表中"),
            _ => tr("把 VoiceX Lab 拖到“输入监控”列表中"),
        };
        div().size_full().p(px(6.)).child(
            div()
                .size_full()
                .relative()
                .flex()
                .items_center()
                .gap(px(16.))
                .pl(px(16.))
                .pr(px(36.))
                .rounded(px(14.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.background.opacity(0.97))
                .shadow_md()
                .text_color(theme.foreground)
                .text_size(px(12.))
                .line_height(px(17.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(2.))
                        .text_color(accent)
                        .child("↑")
                        .child(
                            div()
                                .id("drag-app")
                                .size(px(64.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(14.))
                                .border_1()
                                .border_color(accent.opacity(0.45))
                                .bg(accent.opacity(0.08))
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|guide, _, w, cx| guide.drag(w, cx)),
                                )
                                .child(img(self.icon.clone()).size(px(48.))),
                        )
                        .child(tr("拖动我")),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(14.))
                                .child(title),
                        )
                        .child(
                            div()
                                .text_color(theme.muted_foreground)
                                .child(tr(self.hint)),
                        ),
                )
                .child(
                    Button::new("close-guide")
                        .ghost()
                        .accessibility_label(tr("关闭权限引导"))
                        .absolute()
                        .top(px(7.))
                        .right(px(7.))
                        .size(px(24.))
                        .p_0()
                        .label("×")
                        .on_click(move |_, _, _| {
                            let _ = tx.try_send(Event::Show);
                        }),
                ),
        )
    }
}

#[cfg(all(test, feature = "settings-ui-tests"))]
mod tests {
    use super::*;
    use gpui_kit::{TestAppContext, test::TestWindowExt};
    #[gpui_kit::test]
    async fn guide_can_be_dismissed_without_granting_access(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (bus, rx) = async_channel::unbounded();
        let window = cx.open_window(size(px(WIDTH as f32), px(HEIGHT as f32)), |_, _| {
            Guide::new(bus, PermissionKind::Accessibility)
        });
        cx.update_window(window.into(), |_, w, cx| {
            w.render_frame(cx);
            assert!(w.find("close-guide").visible());
            w.click("close-guide", cx);
        })
        .unwrap();
        assert!(matches!(rx.try_recv(), Ok(Event::Show)));
    }
}
