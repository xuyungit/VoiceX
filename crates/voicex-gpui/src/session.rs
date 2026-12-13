use crate::{Bus, Event, trace};
use std::time::Instant;

pub fn listen(tx: Bus) -> bool {
    #[cfg(target_os = "macos")]
    if !crate::platform::macos::can_listen(true) {
        let _ = tx.try_send(Event::HookError(
            "请允许 VoiceX Lab 输入监控后重新启动".into(),
        ));
        return false;
    }
    use rdev::{EventType::*, Key};
    std::thread::spawn(move || {
        let mut held = false;
        let input = tx.clone();
        let result = rdev::listen(move |key| {
            let at = Instant::now();
            let event = match key.event_type {
                KeyPress(Key::F8) if !held => {
                    held = true;
                    Event::Press(at)
                }
                KeyRelease(Key::F8) if held => {
                    held = false;
                    Event::Up(at)
                }
                KeyPress(Key::Escape) => Event::GlobalEscape,
                _ => return,
            };
            let _ = input.try_send(event);
        });
        trace::mark(0, format!("hook_exit {result:?}"));
        let _ = tx.try_send(Event::HookError(format!("热键监听结束 {result:?}")));
    });
    true
}
