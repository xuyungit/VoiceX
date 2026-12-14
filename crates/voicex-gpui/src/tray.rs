use crate::i18n::tr;
use crate::{Bus, Event};
use tray_icon::{
    Icon, TrayIcon, TrayIconBuilder,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};
/// Builds a crisp 32x32 procedural RGBA icon for the system tray.
///
/// - macOS: monochrome white ring + 3 voice bars rendered as a template icon so macOS
///   automatically adapts it to light/dark menu bars.
/// - Windows: deep obsidian circular badge with luminous sky-blue waveform bars.
fn build_tray_icon() -> Icon {
    const SIZE: u32 = 32;
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
    let cx = (SIZE as f32 - 1.0) * 0.5;
    let cy = (SIZE as f32 - 1.0) * 0.5;

    let bars: [(f32, f32); 3] = [(-5.5, 4.5), (0.0, 7.8), (5.5, 4.5)];

    for y in 0..SIZE {
        for x in 0..SIZE {
            let fx = x as f32;
            let fy = y as f32;
            let dx = fx - cx;
            let dy = fy - cy;
            let r = (dx * dx + dy * dy).sqrt();

            // 3 vertical pill bars representing VoiceX waveform
            let mut bar_alpha: f32 = 0.0;
            for (bx, half_h) in bars {
                let bdx = (dx - bx).abs();
                let bdy = (dy.abs() - (half_h - 1.5)).max(0.0);
                let dist = (bdx * bdx + bdy * bdy).sqrt() - 1.55;
                let a = (0.8 - dist).clamp(0.0, 1.0);
                bar_alpha = bar_alpha.max(a);
            }

            let idx = ((y * SIZE + x) * 4) as usize;

            #[cfg(target_os = "macos")]
            {
                // Outer crisp ring (r in 11.2..13.6) + 3 inner bars, all black/white alpha template
                let ring_dist = (r - 12.6).abs() - 1.25;
                let ring_alpha = (0.75 - ring_dist).clamp(0.0, 1.0);
                let alpha = ring_alpha.max(bar_alpha);
                rgba[idx] = 255;
                rgba[idx + 1] = 255;
                rgba[idx + 2] = 255;
                rgba[idx + 3] = (alpha * 255.0).round() as u8;
            }

            #[cfg(not(target_os = "macos"))]
            {
                // Rounded dark slate badge with luminous cyan-indigo rim and bright white/sky bars
                let disc_alpha = (14.8 - r).clamp(0.0, 1.0);
                if disc_alpha > 0.0 {
                    let rim = (1.0 - ((r - 13.4).abs() / 1.4)).clamp(0.0, 1.0);
                    let mut cr = 24.0 + rim * 76.0;
                    let mut cg = 28.0 + rim * 140.0;
                    let mut cb = 40.0 + rim * 215.0;

                    if bar_alpha > 0.0 {
                        cr = cr * (1.0 - bar_alpha) + 232.0 * bar_alpha;
                        cg = cg * (1.0 - bar_alpha) + 244.0 * bar_alpha;
                        cb = cb * (1.0 - bar_alpha) + 255.0 * bar_alpha;
                    }

                    rgba[idx] = cr.clamp(0.0, 255.0) as u8;
                    rgba[idx + 1] = cg.clamp(0.0, 255.0) as u8;
                    rgba[idx + 2] = cb.clamp(0.0, 255.0) as u8;
                    rgba[idx + 3] = (disc_alpha * 255.0).round() as u8;
                }
            }
        }
    }

    Icon::from_rgba(rgba, SIZE, SIZE).expect("valid 32x32 RGBA tray icon")
}

pub struct Tray {
    _icon: TrayIcon,
    items: [MenuItem; 4],
}

impl Tray {
    pub fn localize(&self) {
        for (item, label) in self.items.iter().zip(labels()) {
            item.set_text(label);
        }
    }
}

fn labels() -> [&'static str; 4] {
    [
        tr("打开 VoiceX Lab"),
        tr("隐藏主窗口"),
        tr("复制上次听写"),
        tr("退出 VoiceX Lab"),
    ]
}
pub fn install(bus: Bus, dictation: bool) -> anyhow::Result<Tray> {
    let menu = Menu::new();
    let [open, hide, copy, quit] = labels().map(|label| MenuItem::new(label, true, None));
    menu.append_items(&[&open, &hide])?;
    if dictation {
        menu.append(&copy)?;
    }
    menu.append_items(&[&PredefinedMenuItem::separator(), &quit])?;
    let items = [open.clone(), hide.clone(), copy.clone(), quit.clone()];
    let copy = copy.id().clone();
    let (open, hide, quit) = (open.id().clone(), hide.id().clone(), quit.id().clone());
    let tx = bus.clone();
    MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: MenuEvent| {
        let cmd = if event.id == open {
            Event::Show
        } else if event.id == hide {
            Event::Hide
        } else if event.id == copy {
            Event::CopyLatest
        } else if event.id == quit {
            Event::Quit
        } else {
            return;
        };
        let _ = tx.try_send(cmd);
    })));
    let builder = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("VoiceX Lab");
    #[cfg(target_os = "macos")]
    let builder = builder.with_icon_templated(build_tray_icon());
    #[cfg(windows)]
    let builder = {
        use tray_icon::{MouseButton, TrayIconEvent};
        let builder = builder
            .with_icon(build_tray_icon())
            .with_menu_on_left_click(false);
        let id = builder.id().clone();
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if matches!(event,TrayIconEvent::DoubleClick{id:ref clicked,button:MouseButton::Left,..} if *clicked==id)
            {
                let _ = bus.try_send(Event::Show);
            }
        }));
        builder
    };
    Ok(Tray {
        _icon: builder.build()?,
        items,
    })
}

#[cfg(target_os = "macos")]
pub(crate) fn restore_macos_activation_policy(app: &objc2_app_kit::NSApplication) {
    let policy = objc2_app_kit::NSApplicationActivationPolicy::Accessory;
    if app.activationPolicy() != policy && !app.setActivationPolicy(policy) {
        crate::trace::mark(0, "failed to restore accessory policy");
    }
}
