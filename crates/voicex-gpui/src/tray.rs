//! The native icon lives on the UI thread. Menu clicks only enqueue commands;
//! selection, synthesis and playback use the same worker as the hotkeys.
use crate::{Bus, Event, i18n, tray_menu::*, tts::reading::ReadKind};
use tray_icon::{
    Icon, TrayIcon, TrayIconBuilder,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};

use voicex_desktop::i18n as labels;

fn decode(bytes: &[u8]) -> anyhow::Result<image::RgbaImage> {
    Ok(image::load_from_memory_with_format(bytes, image::ImageFormat::Png)?.into_rgba8())
}

#[cfg(target_os = "macos")]
fn template() -> anyhow::Result<Icon> {
    let image = decode(MAC_TEMPLATE)?;
    let (w, h) = image.dimensions();
    Ok(Icon::from_rgba_with_scale(
        image.into_raw(),
        w,
        h,
        f64::from(h) / MAC_ICON_HEIGHT_PT,
    )?)
}

#[cfg(windows)]
fn taskbar_icon(light: bool) -> anyhow::Result<Icon> {
    let image = decode(select_windows_tray_icon_bytes(light))?;
    let (w, h) = image.dimensions();
    Ok(Icon::from_rgba(image.into_raw(), w, h)?)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct MenuSpec {
    locale: &'static str,
    modes: ReadingModes,
    active: bool,
    repeat: Option<(u64, crate::reading::RepeatMenu)>,
    update: bool,
    interactive: bool,
}

impl MenuSpec {
    fn build(self) -> anyhow::Result<Menu> {
        let menu = Menu::new();
        let append = |id: &'static str| -> anyhow::Result<()> {
            let label = match id {
                SHOW_MAIN_WINDOW => i18n::tr("打开 VoiceX Lab"),
                QUIT_APP => i18n::tr("退出 VoiceX Lab"),
                _ => labels::tray_label(self.locale, id),
            };
            let key = item_key(id);
            #[cfg(windows)]
            let label = key.map_or_else(
                || label.to_owned(),
                |k| with_access_key(label, k.windows_access_key),
            );
            #[cfg(target_os = "macos")]
            let accelerator = key.map(|k| k.macos_accelerator.parse()).transpose()?;
            #[cfg(not(target_os = "macos"))]
            let accelerator = None;
            menu.append(&MenuItem::with_id(id, label, true, accelerator))?;
            Ok(())
        };
        if self.interactive {
            let reads = self.modes.reading_ids(self.active);
            if !reads.is_empty() {
                for id in reads {
                    append(id)?;
                }
                if let Some((epoch, options)) = self.repeat {
                    let label = if options.cloud {
                        i18n::tr("换语言重读（云端可能再次计费）")
                    } else {
                        i18n::tr("换语言重读")
                    };
                    let sub = tray_icon::menu::Submenu::new(label, true);
                    for (&code, enabled) in crate::reading::SPOKEN_LANGUAGES
                        .iter()
                        .zip(options.languages)
                    {
                        if !enabled {
                            continue;
                        }
                        let name = crate::shell::spoken_label(code);
                        sub.append(&MenuItem::with_id(
                            format!("repeat/{epoch}/{code}"),
                            name,
                            true,
                            None,
                        ))?;
                    }
                    menu.append(&sub)?;
                }
                menu.append(&PredefinedMenuItem::separator())?;
            }
            append(COPY_LAST_DICTATION)?;
            menu.append(&PredefinedMenuItem::separator())?;
        }
        if self.update {
            append(UPDATE_AVAILABLE)?;
        }
        append(SHOW_MAIN_WINDOW)?;
        append(QUIT_APP)?;
        Ok(menu)
    }
}

fn command(id: &str) -> Option<Event> {
    if let Some((epoch, lang)) = id.strip_prefix("repeat/").and_then(|s| s.split_once('/')) {
        return Some(Event::RepeatReading(epoch.parse().ok()?, lang.into()));
    }
    if let Some(kind) = ReadKind::ALL.into_iter().find(|kind| kind.action() == id) {
        return Some(Event::ReadSelection(
            kind,
            crate::selection::SelectionTarget::BeforeTrayMenu,
        ));
    }
    Some(match id {
        STOP_READING => Event::StopReading,
        COPY_LAST_DICTATION => Event::CopyLatest,
        UPDATE_AVAILABLE => Event::Update(crate::updates::Action::Open),
        SHOW_MAIN_WINDOW => Event::Show,
        QUIT_APP => Event::Quit,
        _ => return None,
    })
}

pub struct Tray {
    icon: TrayIcon,
    spec: MenuSpec,
    #[cfg(windows)]
    light: bool,
}

impl Tray {
    pub fn settings_changed(&mut self, modes: ReadingModes) {
        self.refresh(modes, self.spec.active, self.spec.update);
    }

    pub fn allow_repeat(&mut self, epoch: u64, options: crate::reading::RepeatMenu) {
        let next = MenuSpec {
            repeat: Some((epoch, options)),
            ..self.spec
        };
        self.install_menu(next);
    }
    pub fn reading_changed(&mut self, active: bool) {
        self.refresh(self.spec.modes, active, self.spec.update);
    }

    pub fn update_available(&mut self, update: bool) {
        self.refresh(self.spec.modes, self.spec.active, update);
    }

    fn refresh(&mut self, modes: ReadingModes, active: bool, update: bool) {
        let next = MenuSpec {
            modes,
            repeat: if active { self.spec.repeat } else { None },
            active,
            update,
            locale: i18n::locale(),
            ..self.spec
        };
        self.install_menu(next);
    }
    fn install_menu(&mut self, next: MenuSpec) {
        if next == self.spec {
            return;
        }
        match next.build() {
            Ok(menu) => {
                self.icon.set_menu(Some(Box::new(menu)));
                self.spec = next;
            }
            Err(e) => log::warn!("Cannot update tray menu: {e}"),
        }
    }

    #[cfg(windows)]
    pub fn refresh_icon(&mut self, light: bool) {
        if self.light != light {
            match taskbar_icon(light).and_then(|icon| Ok(self.icon.set_icon(Some(icon))?)) {
                Ok(()) => self.light = light,
                Err(e) => log::warn!("Cannot update tray icon: {e}"),
            }
        }
    }
}

pub fn install(bus: Bus, interactive: bool) -> anyhow::Result<Tray> {
    let spec = MenuSpec {
        locale: i18n::locale(),
        modes: ReadingModes::default(),
        active: false,
        repeat: None,
        update: false,
        interactive,
    };
    let tx = bus.clone();
    MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: MenuEvent| {
        if let Some(cmd) = command(event.id.as_ref()) {
            let _ = tx.try_send(cmd);
        }
    })));
    let builder = TrayIconBuilder::new()
        .with_menu(Box::new(spec.build()?))
        .with_tooltip(crate::profile::NAME);
    #[cfg(target_os = "macos")]
    let builder = builder.with_icon_templated(template()?);
    #[cfg(windows)]
    let light = windows_taskbar_uses_light_theme().unwrap_or(false);
    #[cfg(windows)]
    let builder = {
        use tray_icon::{MouseButton, TrayIconEvent};
        let builder = builder
            .with_icon(taskbar_icon(light)?)
            .with_menu_on_left_click(false);
        let id = builder.id().clone();
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if matches!(event, TrayIconEvent::DoubleClick {id:ref clicked,button:MouseButton::Left,..} if *clicked==id)
            {
                let _ = bus.try_send(Event::Show);
            }
        }));
        builder
    };
    Ok(Tray {
        icon: builder.build()?,
        spec,
        #[cfg(windows)]
        light,
    })
}

#[cfg(target_os = "macos")]
pub(crate) use crate::tray_menu::restore_macos_activation_policy;

// Windows can switch the taskbar independently of the app/window theme.
// Sleep on registry notifications instead of polling on the UI thread.
#[cfg(windows)]
pub fn watch_taskbar_theme(bus: Bus) {
    use windows_sys::Win32::{Foundation::ERROR_SUCCESS, System::Registry::*};
    let watcher = std::thread::Builder::new()
        .name("voicex-taskbar".into())
        .spawn(move || {
            let path: Vec<_> = WINDOWS_THEME_KEY.encode_utf16().chain([0]).collect();
            let mut key = std::ptr::null_mut();
            let status =
                unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, KEY_NOTIFY, &mut key) };
            if status != ERROR_SUCCESS {
                log::warn!("Cannot watch Windows theme settings: {status}");
                return;
            }
            loop {
                let status = unsafe {
                    RegNotifyChangeKeyValue(
                        key,
                        0,
                        REG_NOTIFY_CHANGE_LAST_SET,
                        std::ptr::null_mut(),
                        0,
                    )
                };
                if status != ERROR_SUCCESS {
                    log::warn!("Taskbar theme watcher stopped: {status}");
                    break;
                }
                if let Some(light) = windows_taskbar_uses_light_theme()
                    && bus.try_send(Event::TaskbarTheme(light)).is_err()
                {
                    break;
                }
            }
            unsafe {
                RegCloseKey(key);
            }
        });
    if let Err(err) = watcher {
        log::warn!("Cannot start taskbar theme watcher: {err}");
    }
}

// AppKit menus must be exercised on the main thread. This process stops at
// the event bus, before opening the Lab database or registering any hotkeys.
#[cfg(all(target_os = "macos", feature = "settings-ui-tests"))]
pub fn probe() -> anyhow::Result<()> {
    use crate::selection::SelectionTarget;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSMenu, NSWorkspace};
    use tray_icon::menu::ContextMenu;
    use voicex_core::settings::AppSettings;
    let mtm = objc2::MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    restore_macos_activation_policy(&app);
    let foreground = || {
        NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .map(|a| a.processIdentifier())
    };
    let before = foreground();
    let (bus, rx) = async_channel::unbounded();
    let mut tray = install(bus, true)?;
    let item = tray.icon.ns_status_item().unwrap();
    let image = item.button(mtm).unwrap().image().unwrap();
    anyhow::ensure!(image.isTemplate() && image.size().height == MAC_ICON_HEIGHT_PT);
    let settings = AppSettings {
        tts_summary_enabled: true,
        ..Default::default()
    };
    tray.settings_changed(ReadingModes::from(&settings));
    for locale in [
        voicex_core::ui_locale::LOCALE_ZH_CN,
        voicex_core::ui_locale::LOCALE_EN_US,
    ] {
        i18n::apply(locale);
        tray.settings_changed(ReadingModes::from(&settings));
        for kind in ReadKind::ALL {
            for active in [false, true] {
                tray.reading_changed(active);
                let menu = tray.spec.build()?;
                // The native reference stays borrowed from the live menu.
                let native = unsafe { &*menu.ns_menu().cast::<NSMenu>() };
                let id = if active { STOP_READING } else { kind.action() };
                let label = labels::tray_label(locale, id);
                let index =
                    native.indexOfItemWithTitle(&objc2_foundation::NSString::from_str(label));
                anyhow::ensure!(index >= 0, "Missing {label}");
                let item = native.itemAtIndex(index).unwrap();
                anyhow::ensure!(!item.keyEquivalent().is_empty());
                native.performActionForItemAtIndex(index);
                let event = rx.try_recv()?;
                let correct = match event {
                    Event::ReadSelection(k, SelectionTarget::BeforeTrayMenu) => {
                        !active && k == kind
                    }
                    Event::StopReading => active,
                    _ => false,
                };
                anyhow::ensure!(correct && rx.is_empty(), "Unexpected action for {label}");
                println!("{label} ⌘{}", item.keyEquivalent());
            }
        }
        let menu = MenuSpec {
            interactive: false,
            ..tray.spec
        }
        .build()?;
        let native = unsafe { &*menu.ns_menu().cast::<NSMenu>() };
        anyhow::ensure!(native.numberOfItems() == 2);
        native.performActionForItemAtIndex(0);
        native.performActionForItemAtIndex(1);
        anyhow::ensure!(matches!(rx.try_recv()?, Event::Show));
        anyhow::ensure!(matches!(rx.try_recv()?, Event::Quit) && rx.is_empty());
        println!("Minimal menu {locale}: show, quit");
    }
    anyhow::ensure!(app.activationPolicy() == NSApplicationActivationPolicy::Accessory);
    anyhow::ensure!(foreground() == before && app.keyWindow().is_none());
    println!("Accessory, unchanged foreground, 18 pt template");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::selection::SelectionTarget;
    use voicex_core::settings::AppSettings;

    #[test]
    fn selection_commands_use_the_previous_window_and_stop_replaces_all_reads() {
        assert!(
            matches!(command("repeat/42/ja"), Some(Event::RepeatReading(42, lang)) if lang=="ja")
        );
        let mut s = AppSettings::default();
        assert_eq!(
            ReadingModes::from(&s).reading_ids(false),
            [READ_SELECTION, TRANSLATE_SELECTION]
        );
        s.tts_summary_enabled = true;
        let modes = ReadingModes::from(&s);
        assert_eq!(
            modes.reading_ids(false),
            [READ_SELECTION, TRANSLATE_SELECTION, SUMMARY_SELECTION]
        );
        for (id, kind) in modes.reading_ids(false).into_iter().zip(ReadKind::ALL) {
            assert!(
                matches!(command(id), Some(Event::ReadSelection(k, SelectionTarget::BeforeTrayMenu)) if k == kind)
            );
            assert!(item_key(id).is_some());
        }
        assert_eq!(modes.reading_ids(true), [STOP_READING]);
        assert!(matches!(command(STOP_READING), Some(Event::StopReading)));
        assert!(ReadingModes::default().reading_ids(false).is_empty());
        assert_eq!(ReadingModes::default().reading_ids(true), [STOP_READING]);
    }

    #[test]
    fn taskbar_variants_and_windows_menu_keys_follow_the_original_assets() {
        let light = decode(select_windows_tray_icon_bytes(true)).unwrap();
        let dark = decode(select_windows_tray_icon_bytes(false)).unwrap();
        assert_eq!(light.dimensions(), (64, 64));
        assert_eq!(dark.dimensions(), (64, 64));
        assert_ne!(light.as_raw(), dark.as_raw());
        let key = item_key(SUMMARY_SELECTION).unwrap().windows_access_key;
        assert_eq!(with_access_key("朗读概要", key), "朗读概要(&Y)");
        assert_eq!(with_access_key("Read Summary", key), "Read Summar&y");
    }
}
