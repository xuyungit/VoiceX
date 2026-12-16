//! GPUI owns the panel, Metal surface and display link as a unit. Reopen the
//! popup through GPUI and move only the HUD's Rust state between the windows.
use super::view::HudView;
use crate::{Bus, Event, open_hud, platform, trace};
use anyhow::Context as _;
use gpui_kit::{App, AsyncApp, DisplayChanges, DisplayEvent, Subscription, WindowHandle, WindowId};
use objc2_app_kit::{NSWindowAnimationBehavior, NSWindowOcclusionState};
use std::time::Duration;

type Hud = WindowHandle<HudView>;

pub enum Request {
    Displays,
    Missing { window: WindowId, epoch: u64 },
}

pub fn observe_displays(bus: Bus, cx: &App) -> Subscription {
    let mut pending = None;
    cx.observe_displays(move |event, cx| {
        if matches!(event, DisplayEvent::Changed { changes, .. } if !changes.contains(DisplayChanges::BOUNDS)) {
            return;
        }
        trace::mark(0, format!("hud_display {event:?}"));
        // GPUI already diffs display IDs and bounds. Drop the previous task
        // to coalesce the removal and the remaining display's bounds change.
        let tx = bus.clone();
        pending.replace(cx.spawn(async move |cx| {
            cx.background_executor().timer(Duration::from_millis(500)).await;
            let _ = tx.try_send(Event::RefreshHud(Request::Displays));
        }));
    })
}

pub fn configure(hud: Hud, cx: &mut AsyncApp) -> anyhow::Result<()> {
    // Setting the panel style can synchronously re-enter GPUI's resize handler.
    let panel = hud
        .update(cx, |_, w, _| platform::macos::extract_ns_window(w))?
        .context("missing GPUI HUD panel")?;
    platform::macos::configure_hud_panel(panel);
    Ok(())
}

// An occluded panel can stop receiving GPUI frames altogether. The check
// must run on a timer independent of that window's display link.
pub fn verify(hud: Hud, epoch: u64, initial_frame: u64, retry: Option<Bus>, cx: &App) {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_millis(250)).await;
        let check = hud.update(cx, |v, w, _| {
            if v.epoch != epoch || !v.state.visible || v.state.exiting {
                return;
            }
            let Some(panel) = platform::macos::extract_ns_window(w) else {
                log::warn!("Cannot check HUD Space without its panel");
                return;
            };
            let shown = panel.isVisible();
            let active_space = panel.isOnActiveSpace();
            let exposed = panel.occlusionState().contains(NSWindowOcclusionState::Visible);
            trace::mark(epoch, format!(
                "hud_space panel={} shown={shown} active_space={active_space} exposed={exposed} frames={} key={}",
                panel.windowNumber(), v.frame, panel.isKeyWindow()
            ));
            if shown && active_space && exposed && v.frame > initial_frame {
                return;
            }
            if let Some(tx) = retry {
                let _ = tx.try_send(Event::RefreshHud(Request::Missing {
                    window: hud.window_id(), epoch,
                }));
            } else {
                log::warn!("Replacement HUD still unavailable on the active Space");
            }
        });
        if let Err(e) = check {
            trace::detail(epoch, format!("hud_check_retired {e}"));
        }
    }).detach();
}

pub async fn refresh(old: Hud, request: Request, cx: &mut AsyncApp) -> anyhow::Result<Hud> {
    if let Request::Missing { window, epoch } = request
        && (old.window_id() != window
            || !old.read_with(cx, |v, _| {
                v.epoch == epoch && v.state.visible && !v.state.exiting
            })?)
    {
        return Ok(old);
    }
    if cx.update(|cx| cx.displays().is_empty()) {
        return Ok(old);
    }
    let previous = old.entity(cx)?;
    let next = cx.update(open_hud).await?;
    if let Err(e) = configure(next, cx) {
        next.update(cx, |_, w, _| w.remove_window())?;
        return Err(e);
    }
    next.update(cx, |view, w, cx| {
        // The replacement's initial draw is transparent. Transfer the live
        // meter, text and animation only after its renderer is configured.
        previous.update(cx, |source, _| {
            if source.state.visible && !source.state.exiting {
                std::mem::swap(view, source);
            }
        });
        let resume = view.state.visible;
        view.state.screen_width = platform::locate(w, resume, cx);
        if resume {
            w.refresh();
            cx.notify();
            verify(next, view.epoch, view.frame, None, cx);
        }
        trace::mark(view.epoch, format!("hud_replaced resume={resume}"));
    })?;
    // GPUI closes the native window asynchronously. Suppress AppKit's
    // separate fade-out so the previous capsule cannot overlap the new one.
    // The transfer has committed. Cleanup failure cannot roll it back.
    match old.update(cx, |_, w, _| {
        let panel = platform::macos::extract_ns_window(w);
        w.remove_window();
        panel
    }) {
        Ok(Some(panel)) => {
            panel.setAnimationBehavior(NSWindowAnimationBehavior::None);
            panel.orderOut(None);
        }
        Ok(None) => log::warn!("No native panel for retired HUD"),
        Err(e) => log::warn!("Cannot retire previous HUD: {e}"),
    }
    Ok(next)
}
