//! Cooperative restart for debug daily builds launched by cargo xtask dev.
use crate::{Bus, Event, Lab, updates, work_gate::InstallPermit};
use gpui_kit::App;
use std::{env, fs, io::Write, path::PathBuf};

/// Only the launching xtask owns the write end of this child's stdin pipe.
/// Losing the parent or closing the terminal is not a reload request.
pub(super) fn listen(bus: &Bus) -> std::io::Result<bool> {
    let Some(ack) = env::var_os("VOICEX_DEV_WATCH") else {
        return Ok(false);
    };
    let bus = bus.clone();
    std::thread::Builder::new()
        .name("dev-reload".into())
        .spawn(move || {
            let mut command = String::new();
            if std::io::stdin().read_line(&mut command).is_ok() && command == "reload\n" {
                let _ = bus.try_send(Event::DevReload(ack.into()));
            }
        })?;
    Ok(env::var_os("VOICEX_DEV_BACKGROUND").is_some())
}

impl Lab {
    // Run the final idle check on the UI event loop. No new recording can
    // start between acquiring the exclusive permit and normal shutdown.
    pub(super) fn prepare_reload(&self, ack: PathBuf, cx: &mut App) -> Option<InstallPermit> {
        let Ok(permit) = updates::handoff(&updates::GATE, self.busy_for_restart(cx)) else {
            self.later(300, Event::DevReload(ack), cx);
            return None;
        };
        let active = self
            .main
            .update(cx, |_, w, _| w.is_window_active())
            .unwrap_or(false);
        let state = if active { "foreground" } else { "background" };
        if let Err(e) = fs::File::create_new(ack).and_then(|mut f| f.write_all(state.as_bytes())) {
            eprintln!("Cannot acknowledge dev restart: {e}");
            return None;
        }
        Some(permit)
    }
}
