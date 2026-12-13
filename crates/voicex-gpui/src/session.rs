use crate::{Bus, Event, trace};
use std::time::Instant;

#[derive(Default, Debug)]
pub struct Session {
    pub epoch: u64,
    pub active: bool,
    pub live: bool,
    pub quitting: bool,
}
impl Session {
    pub fn begin(&mut self, live: bool) -> bool {
        if self.quitting || self.active && self.live {
            return false;
        }
        self.epoch += 1;
        self.active = true;
        self.live = live;
        true
    }
    pub fn accepts(&self, epoch: u64) -> bool {
        self.active && self.epoch == epoch && !self.quitting
    }
    pub fn end(&mut self, epoch: u64) -> bool {
        if !self.accepts(epoch) {
            return false;
        }
        self.active = false;
        true
    }
    pub fn can_hide(&self, epoch: u64) -> bool {
        !self.active && self.epoch == epoch
    }
}

pub fn listen(tx: Bus) {
    #[cfg(target_os = "macos")]
    if !crate::platform::macos::can_listen(true) {
        let _ = tx.try_send(Event::HookError(
            "请允许 VoiceX Lab 输入监控后重新启动".into(),
        ));
        return;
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
                KeyPress(Key::Escape) if held => Event::Cancel,
                _ => return,
            };
            let _ = input.try_send(event);
        });
        trace::mark(0, format!("hook_exit {result:?}"));
        let _ = tx.try_send(Event::HookError(format!("热键监听结束 {result:?}")));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn late_pcm_preview_and_exit_are_inert() {
        let mut s = Session::default();
        assert!(s.begin(false));
        assert!(s.begin(true));
        assert!(!s.begin(false));
        assert!(!s.begin(true));
        assert!(!s.end(1));
        assert!(s.end(2));
        assert!(!s.accepts(2));
        assert!(s.can_hide(2));
        assert!(s.begin(true));
        assert!(!s.can_hide(2));
        assert!(!s.accepts(2));
        s.quitting = true;
        assert!(!s.accepts(3));
        assert!(!s.begin(true));
    }
}
