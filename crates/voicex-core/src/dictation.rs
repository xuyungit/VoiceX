//! The host owns devices and windows. Only the matching generation may finish,
//! start inference or commit a result. Cancellation also reaches native inference.
use crate::local_asr::Cancel;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Preview,
    Reading,
    Meter,
    Button,
    Hold,
    File,
}
impl Source {
    pub fn uses_microphone(self) -> bool {
        matches!(self, Self::Meter | Self::Button | Self::Hold)
    }
    pub fn keeps_samples(self) -> bool {
        matches!(self, Self::Button | Self::Hold)
    }
}
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    #[default]
    Idle,
    Active(Source),
    ClosingInput,
    Recognizing,
    Correcting,
    Delivering,
}
#[derive(Default)]
pub struct Session {
    epoch: u64,
    stage: Stage,
    token: Cancel,
    quitting: bool,
}
impl Session {
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    pub fn stage(&self) -> Stage {
        self.stage
    }
    pub fn quitting(&self) -> bool {
        self.quitting
    }
    pub fn begin(&mut self, source: Source) -> bool {
        if self.quitting || !matches!(self.stage, Stage::Idle | Stage::Active(Source::Preview)) {
            return false;
        }
        self.epoch += 1;
        self.token = Cancel::default();
        self.stage = if source == Source::File {
            Stage::Recognizing
        } else {
            Stage::Active(source)
        };
        true
    }
    pub fn accepts(&self, epoch: u64) -> bool {
        !self.quitting && self.stage != Stage::Idle && self.epoch == epoch
    }
    pub fn finish_input(&mut self, source: Source) -> bool {
        if self.stage != Stage::Active(source) || !source.keeps_samples() {
            return false;
        }
        self.stage = Stage::ClosingInput;
        true
    }
    pub fn input_closed(&mut self, epoch: u64) -> bool {
        if !self.accepts(epoch) || self.stage != Stage::ClosingInput {
            return false;
        }
        self.stage = Stage::Recognizing;
        true
    }
    pub fn recognition(&self, epoch: u64) -> Option<Cancel> {
        (self.accepts(epoch) && self.stage == Stage::Recognizing).then(|| self.token.clone())
    }
    pub fn begin_correction(&mut self, epoch: u64) -> bool {
        if !self.accepts(epoch) || self.stage != Stage::Recognizing {
            return false;
        }
        self.stage = Stage::Correcting;
        true
    }
    pub fn begin_delivery(&mut self, epoch: u64) -> Option<Cancel> {
        if !self.accepts(epoch) || !matches!(self.stage, Stage::Recognizing | Stage::Correcting) {
            return None;
        }
        self.stage = Stage::Delivering;
        Some(self.token.clone())
    }
    pub fn end(&mut self, epoch: u64) -> bool {
        if !self.accepts(epoch) {
            return false;
        }
        self.token.cancel();
        self.stage = Stage::Idle;
        true
    }
    pub fn can_hide(&self, epoch: u64) -> bool {
        self.stage == Stage::Idle && self.epoch == epoch
    }
    pub fn quit(&mut self) {
        self.end(self.epoch);
        self.quitting = true;
    }
}

#[cfg(test)]
mod tests {
    use super::{Session, Source::*, Stage};
    #[test]
    fn a_late_read_cannot_stop_or_hide_the_next_dictation() {
        let mut session = Session::default();
        assert!(session.begin(Reading));
        let read = session.epoch();
        assert!(!session.finish_input(Reading));
        assert!(session.end(read));
        assert!(session.begin(Hold));
        assert!(!session.begin(Reading));
        assert!(!session.accepts(read));
        assert!(!session.end(read));
        assert!(!session.can_hide(read));
        assert_eq!(session.stage(), Stage::Active(Hold));
    }

    #[test]
    fn cancelled_correction_cannot_deliver_into_a_new_session() {
        let mut s = Session::default();
        assert!(s.begin(File));
        let first = s.recognition(1).unwrap();
        assert!(s.begin_correction(1));
        assert!(s.end(1));
        assert!(first.is_cancelled());
        assert!(s.begin(File));
        assert!(!s.begin_correction(1));
        assert!(s.begin_delivery(1).is_none());
        assert!(s.begin_correction(2));
        assert!(s.begin_delivery(2).is_some());
        assert!(s.begin_delivery(2).is_none());
    }
    #[test]
    fn late_pcm_preview_and_exit_are_inert() {
        let mut s = Session::default();
        assert!(s.begin(Preview));
        assert!(s.begin(Hold));
        assert!(!s.begin(Preview));
        assert!(!s.begin(Hold));
        assert!(!s.end(1));
        assert!(s.end(2));
        assert!(!s.accepts(2));
        assert!(s.can_hide(2));
        assert!(s.begin(Button));
        assert!(!s.can_hide(2));
        assert!(!s.accepts(2));
        s.quit();
        assert!(!s.accepts(3));
        assert!(!s.begin(Hold));
    }
    #[test]
    fn release_only_finishes_its_own_capture_once() {
        let mut s = Session::default();
        assert!(s.begin(Button));
        assert!(!s.finish_input(Hold));
        assert!(s.finish_input(Button));
        assert!(!s.finish_input(Button));
        assert!(s.recognition(1).is_none());
        assert!(s.input_closed(1));
        assert!(!s.input_closed(1));
        let token = s.recognition(1).unwrap();
        assert!(!token.is_cancelled());
        s.end(1);
        assert!(s.begin(File));
        assert!(token.is_cancelled());
        assert!(s.recognition(1).is_none());
        let token = s.recognition(2).unwrap();
        s.quit();
        assert!(token.is_cancelled());
    }
    #[test]
    fn cancellation_during_stop_drops_late_audio() {
        let mut s = Session::default();
        s.begin(Hold);
        s.finish_input(Hold);
        s.end(1);
        s.begin(Hold);
        s.finish_input(Hold);
        assert!(!s.input_closed(1));
        assert!(s.input_closed(2));
    }
}
