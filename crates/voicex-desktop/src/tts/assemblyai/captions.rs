//! https://www.assemblyai.com/docs/tts/word-boundaries
//! The HTTP response times the original words relative to this request.
//! Keep the written text (including spacing and punctuation) for display.
use super::{CloudRead, PCM_RATE};
use crate::tts::caption_timeline::CaptionTimeline;
use serde_json::Value;
use std::sync::{Arc, Mutex};

pub(super) struct Captions<'a> {
    timeline: Arc<Mutex<CaptionTimeline>>,
    index: usize,
    text: &'a str,
    cues: Vec<String>,
}

impl<'a> Captions<'a> {
    pub fn begin(read: &CloudRead, index: usize, text: &'a str) -> Option<Self> {
        let timeline = read.timeline(PCM_RATE);
        let cues = timeline.lock().unwrap().start_cues(index, text)?;
        Some(Self {
            timeline,
            index,
            text,
            cues,
        })
    }

    pub fn finish(&self, words: &Value, speed: f32) {
        // Timings are optional. Never invent a clock or repeat synthesis on
        // a missing alignment. The complete request is still known exactly.
        let schedule = schedule(&self.cues, words, speed).unwrap_or_else(|| {
            let reason = if words.is_null() {
                "missing"
            } else {
                "unaligned"
            };
            crate::tts::log_event("assemblyai_caption_untimed", &[("reason", reason.into())]);
            vec![(0, self.text.into())]
        });
        self.timeline
            .lock()
            .unwrap()
            .replace_request(self.index, schedule);
    }
}

fn schedule(cues: &[String], words: &Value, speed: f32) -> Option<Vec<(u64, String)>> {
    // The API guarantees that concatenated tokens reproduce the input
    // without whitespace. A CJK token may include an adjacent quote or stop.
    let mut tokens = words.as_array()?.iter();
    let mut result = Vec::new();
    for cue in cues {
        let compact = cue
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>();
        let mut remaining = compact.as_str();
        let mut start = None;
        while !remaining.is_empty() {
            let token = tokens.next()?;
            let word = token["word"].as_str()?;
            start.get_or_insert(token["start"].as_u64()?);
            remaining = remaining.strip_prefix(word)?;
        }
        let ms = (start? as f64 / f64::from(speed)).round() as u64;
        if result.last().is_some_and(|(prior, _)| *prior >= ms) {
            return None;
        }
        result.push((if result.is_empty() { 0 } else { ms }, cue.clone()));
    }
    tokens.next().is_none().then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn late_timings_follow_played_samples_at_the_selected_speed() {
        let read = CloudRead::default();
        let text = "你好。\n\n明天见！";
        let captions = Captions::begin(&read, 0, text).unwrap();
        let timeline = read.timeline(PCM_RATE);
        let at = |samples| timeline.lock().unwrap().at(0, samples).unwrap().text;
        let boundary = u64::from(PCM_RATE);
        assert_eq!(at(boundary), "你好。\n\n");
        captions.finish(
            &json!([
                {"word":"你","start":80},{"word":"好。","start":310},
                {"word":"明","start":1500},{"word":"天","start":1720},{"word":"见！","start":1930}
            ]),
            1.5,
        );
        assert_eq!(at(boundary - 1), "你好。\n\n");
        assert_eq!(at(boundary), "明天见！");
        captions.finish(&json!([{"word":"错误","start":0}]), 1.);
        assert_eq!(at(boundary), text);
        assert!(Captions::begin(&read, 1, "单句。").is_none());
        assert_eq!(timeline.lock().unwrap().at(1, 0).unwrap().text, "单句。");
    }
}
