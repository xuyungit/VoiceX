use crate::{
    Bus, Event,
    audio::{Levels, MicrophoneLevel, meter::RecordingLevelMeter},
    hud::state::*,
};
use serde::Deserialize;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cue {
    Stream,
    Batch,
    Refining,
    CompactRead,
    Caption,
    Error,
}
#[derive(Clone, Deserialize)]
pub struct Step(pub u64, pub Cue, pub String, pub String);
#[derive(Deserialize)]
pub struct Replay {
    pub events: Vec<Step>,
    step: u64,
    duration: u64,
    offsets: [f32; 5],
    levels: Vec<f32>,
}
impl Replay {
    pub fn load() -> Self {
        serde_json::from_str(include_str!("../fixtures/replay.json")).unwrap()
    }
    pub fn play(self, epoch: u64, levels: Levels, start: Instant, bus: Bus) -> Arc<AtomicBool> {
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        std::thread::spawn(move || {
            let mut meter = RecordingLevelMeter::new();
            let mut cues = self.events.into_iter().peekable();
            let mut cue = Cue::Stream;
            for ms in (0..self.duration).step_by(self.step as usize) {
                std::thread::sleep(Duration::from_millis(ms).saturating_sub(start.elapsed()));
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                while cues.peek().is_some_and(|c| c.0 <= ms) {
                    let step = cues.next().unwrap();
                    if step.1 != cue {
                        meter = RecordingLevelMeter::new();
                        cue = step.1;
                    }
                    if bus.try_send(Event::Cue(epoch, step)).is_err() {
                        return;
                    }
                }
                let db = self.levels[(ms / self.step) as usize % self.levels.len()];
                let level = 10f32.powf(db / 20.);
                match cue {
                    Cue::CompactRead => {
                        let _ = bus.try_send(Event::Reading(epoch, level));
                    }
                    Cue::Stream | Cue::Batch => {
                        let frame = MicrophoneLevel {
                            level,
                            interval_ms: self.step as f32,
                            bands: self.offsets.map(|v| db + v),
                        };
                        levels.write(start, meter.push(frame, ms as f64), false);
                    }
                    _ => levels.write(start, Default::default(), false),
                }
            }
            std::thread::sleep(
                Duration::from_millis(self.duration).saturating_sub(start.elapsed()),
            );
            let _ = bus.try_send(Event::End(epoch));
        });
        cancel
    }
}
impl Step {
    pub fn apply(self, state: &mut HudSharedState) {
        let Self(_, cue, committed, pending) = self;
        state.has_reading_level = false;
        state.presentation = HudPresentation::Stream;
        state.mode = HudMode::PushToTalk;
        state.committed_chars = committed.trim_start().graphemes(true).count();
        match cue {
            Cue::Stream => state.partial_text = committed + &pending,
            Cue::Refining => state.mode = HudMode::Refining,
            Cue::Batch => {
                state.presentation = HudPresentation::Batch;
                state.partial_text.clear();
            }
            Cue::CompactRead => {
                state.presentation = HudPresentation::CompactRead;
                state.mode = HudMode::ReadingSpeak;
            }
            Cue::Caption => {
                state.presentation = HudPresentation::Caption;
                state.mode = HudMode::ReadingSpeak;
                state.caption_text = committed;
            }
            Cue::Error => {
                state.mode = HudMode::Error;
                state.error_message = committed;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trim_and_revise_graphemes() {
        let mut st = HudSharedState::new();
        Step(0, Cue::Stream, "   👩‍🔬e\u{301}".into(), " 测试".into()).apply(&mut st);
        assert_eq!(st.committed_chars, 2);
        assert_eq!(st.raw_display_text(), "👩‍🔬e\u{301} 测试");
        Step(20, Cue::Stream, "  文字".into(), "".into()).apply(&mut st);
        assert_eq!(st.raw_display_text(), "文字");
    }
}
