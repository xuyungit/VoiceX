//! Captions placed by the service's own clock rather than by request seams.
//!
//! Most cloud backends caption per request: each request is a caption-sized
//! piece, and the sink knows where each one begins in the sample stream (see
//! [`cloud_playback`](super::cloud_playback)). A service that reports when it
//! speaks each character lets a read go out as one request instead — the
//! seams are then only the service's own chunk boundaries, and the client can
//! no longer cut anywhere it should not. The backend feeds this timeline as
//! the timing arrives; `progress` looks the caption up by how far into its
//! request the device has played.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use super::SpeechProgress;
use super::playback::PlaybackHandle;

/// Keep the source intact so service offsets (including whitespace and
/// paired punctuation) stay valid. Only the HUD normalizes whitespace.
pub(super) fn sentence_cues(text: &str, limit: usize) -> Vec<String> {
    use unicode_segmentation::UnicodeSegmentation;

    // Soft width for two lines on a laptop. Actual glyph widths are measured by the HUD.
    const HALF_WIDTH_UNITS: usize = 104;
    let mut cues: Vec<String> = Vec::new();
    let mut pending = String::new();
    for sentence in text.split_sentence_bounds() {
        let chars: Vec<_> = sentence.chars().collect();
        let mut start = 0;
        while start < chars.len() {
            let mut width = 0;
            let count = chars[start..]
                .iter()
                .take(limit.max(1))
                .take_while(|c| {
                    width += if c.is_ascii() { 1 } else { 2 };
                    width <= HALF_WIDTH_UNITS
                })
                .count();
            let len = if start + count == chars.len() {
                count
            } else {
                super::speech_boundary(&chars, start, count, true)
            };
            pending.extend(&chars[start..start + len]);
            if !pending.trim().is_empty() {
                cues.push(std::mem::take(&mut pending));
            } else if let Some(previous) = cues.last_mut() {
                previous.push_str(&pending);
                pending.clear();
            }
            start += len;
        }
    }
    if cues.is_empty() {
        cues.push(pending);
    }
    cues
}

/// For providers that time the first word after the cut. The aligner
/// takes one-based positions. Some services attach a stop to the next
/// word instead; those have their own convention (see Aliyun).
pub(super) fn word_cuts(cues: &[String]) -> Vec<usize> {
    cues.iter()
        .take(cues.len().saturating_sub(1))
        .scan(0, |at, part| {
            *at += part.chars().count();
            Some(*at + 1)
        })
        .collect()
}

/// An unavailable word boundary must not drop text or advance to the last
/// sentence at time zero. Keep adjacent cues together until a known cut.
pub(super) fn timed_cues(
    cues: &[String],
    first_ms: u64,
    times: &[Option<u64>],
    finished: bool,
) -> Vec<(u64, String)> {
    // While alignments are in flight the trailing cues are still in the future.
    let cues = if finished {
        cues
    } else {
        &cues[..times.iter().rposition(Option::is_some).map_or(1, |i| i + 2)]
    };
    let mut schedule = vec![(first_ms, cues[0].clone())];
    for (i, part) in cues.iter().enumerate().skip(1) {
        let (last_ms, text) = schedule.last_mut().unwrap();
        if let Some(&Some(ms)) = times.get(i - 1)
            && ms > *last_ms
        {
            schedule.push((ms, part.clone()));
        } else {
            text.push_str(part);
        }
    }
    schedule
}

struct TimedCaption {
    /// Milliseconds from the first sample of the caption's request.
    start_ms: u64,
    text: String,
}

/// Every caption of one read, per request, in speaking order.
pub struct CaptionTimeline {
    sample_rate: u32,
    requests: Vec<Vec<TimedCaption>>,
}

impl CaptionTimeline {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            requests: Vec::new(),
        }
    }

    /// A request can start playing before word boundaries are delivered.
    /// A single cue needs no timing subscription at all.
    pub(super) fn start_cues(&mut self, request: usize, text: &str) -> Option<Vec<String>> {
        let cues = sentence_cues(text, super::reading::CAPTION_PIECE_LIMIT);
        self.replace_request(request, vec![(0, cues[0].clone())]);
        (cues.len() > 1).then_some(cues)
    }

    /// Start (or restart) placing captions for request `request`. A retried
    /// request sends its chunks again from the first, so whatever the failed
    /// attempt placed goes.
    pub fn begin_request(&mut self, request: usize) {
        if self.requests.len() <= request {
            self.requests.resize_with(request + 1, Vec::new);
        }
        self.requests[request].clear();
    }

    /// Place a caption. Starts never go backwards, so the lookup can take the
    /// last caption that has started.
    pub fn push(&mut self, request: usize, start_ms: u64, text: String) {
        let Some(captions) = self.requests.get_mut(request) else {
            return;
        };
        let start_ms = captions
            .last()
            .map_or(start_ms, |last| start_ms.max(last.start_ms));
        captions.push(TimedCaption { start_ms, text });
    }

    /// Replace only the open chunk as its cumulative word timings arrive.
    /// Earlier chunks of the same request are already final.
    pub(super) fn replace_provisional(
        &mut self,
        request: usize,
        previous: usize,
        schedule: Vec<(u64, String)>,
    ) {
        let entries = &mut self.requests[request];
        entries.truncate(entries.len() - previous);
        for (ms, text) in schedule {
            self.push(request, ms, text);
        }
    }

    /// Replace a request's schedule when sentence and word metadata arrive
    /// interleaved. Late boundaries must retain their timestamps, not be
    /// clamped to the previously received boundary's time.
    pub fn replace_request(&mut self, request: usize, mut captions: Vec<(u64, String)>) {
        if self.requests.len() <= request {
            self.requests.resize_with(request + 1, Vec::new);
        }
        captions.sort_by_key(|(ms, _)| *ms);
        self.requests[request] = captions
            .into_iter()
            .map(|(start_ms, text)| TimedCaption { start_ms, text })
            .collect();
    }

    /// The caption being heard once `samples` of request `request` have
    /// played. `total` is `None`: how many captions a read has is only known
    /// once the service has sent its last chunk.
    pub fn at(&self, request: usize, samples: u64) -> Option<SpeechProgress> {
        let captions = self.requests.get(request)?;
        let ms = samples * 1000 / u64::from(self.sample_rate.max(1));
        let position = captions.iter().rposition(|c| c.start_ms <= ms)?;
        let before: usize = self.requests[..request].iter().map(Vec::len).sum();
        Some(SpeechProgress {
            index: before + position,
            total: None,
            text: captions[position].text.clone(),
        })
    }
}

/// Report the current timed caption only while this read is speaking.
/// The playback handle can outlive its final audible sample.
pub fn progress(
    speaking: &AtomicBool,
    timeline: &CaptionTimeline,
    playback: &Mutex<Option<PlaybackHandle>>,
) -> Option<SpeechProgress> {
    if !speaking.load(Ordering::SeqCst) {
        return None;
    }
    let (request, samples) = playback.lock().ok()?.as_ref()?.position()?;
    timeline.at(request, samples)
}

/// When each cut in `text` is spoken, given the service's timing of what it
/// actually said: `spoken` is its characters in order, each with the start of
/// the word it belongs to.
///
/// The service times the text it speaks, not the text it was sent — digits
/// come back as 五点六六, `%` as 百分之, letters lower-cased — so positions do
/// not carry over. The characters the two share, which is nearly all of the
/// Chinese and the punctuation, are aligned instead (longest common
/// subsequence), and a cut takes the time of the character just before it.
/// That is usually the full stop closing the previous caption, which the
/// service attaches to the character after it: its time is the new caption's
/// first sound, even when that sound is a number no character matches.
/// `None` for a cut with nothing recognizable at or after it.
pub fn cut_times(text: &[char], cuts: &[usize], spoken: &[(char, u64)]) -> Vec<Option<u64>> {
    fn fold(ch: char) -> char {
        ch.to_ascii_lowercase()
    }
    let a: Vec<(usize, char)> = text
        .iter()
        .enumerate()
        .filter(|(_, ch)| !ch.is_whitespace())
        .map(|(index, &ch)| (index, fold(ch)))
        .collect();
    let b: Vec<(char, u64)> = spoken
        .iter()
        .filter(|(ch, _)| !ch.is_whitespace())
        .map(|&(ch, ms)| (fold(ch), ms))
        .collect();

    // lengths[i][j]: common subsequence of a[i..] and b[j..].
    let width = b.len() + 1;
    let mut lengths = vec![0u32; (a.len() + 1) * width];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lengths[i * width + j] = if a[i].1 == b[j].0 {
                lengths[(i + 1) * width + j + 1] + 1
            } else {
                lengths[(i + 1) * width + j].max(lengths[i * width + j + 1])
            };
        }
    }
    // Walked forward, so the pairs come out in text order.
    let mut matched: Vec<(usize, u64)> = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i].1 == b[j].0 {
            matched.push((a[i].0, b[j].1));
            i += 1;
            j += 1;
        } else if lengths[(i + 1) * width + j] >= lengths[i * width + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }

    cuts.iter()
        .map(|&cut| {
            matched
                .iter()
                .find(|(index, _)| index + 1 >= cut)
                .map(|&(_, ms)| ms)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentence_cuts_keep_numbers_and_prefer_clauses_for_long_text() {
        assert_eq!(
            sentence_cues("使用 STT 3.7。\n\n下一句！", 120),
            ["使用 STT 3.7。\n\n", "下一句！"]
        );
        let left = format!("{}，", "前".repeat(35));
        let right = format!("{}。", "后".repeat(24));
        assert_eq!(sentence_cues(&format!("{left}{right}"), 120), [left, right]);
    }

    /// Spoken characters as the service reports them: per word, punctuation
    /// riding on the character after it.
    fn words(list: &[(&str, u64)]) -> Vec<(char, u64)> {
        list.iter()
            .flat_map(|(text, ms)| text.chars().map(move |ch| (ch, *ms)))
            .collect()
    }

    #[test]
    fn a_cut_is_timed_through_what_the_service_rewrote() {
        let text: Vec<char> = "增加到10.05千牛。3 组对比。".chars().collect();
        let spoken = words(&[
            ("增", 0),
            ("加", 100),
            ("到", 200),
            ("十", 300),
            ("点", 400),
            ("零", 500),
            ("五", 600),
            ("千", 700),
            ("牛", 800),
            ("。三", 1_200),
            ("组", 1_400),
            ("对", 1_500),
            ("比", 1_600),
            ("。", 1_700),
        ]);
        // The second caption opens on a digit no spoken character matches;
        // the full stop before it carries the time of its first sound.
        let cut = text.iter().position(|&ch| ch == '3').unwrap();
        assert_eq!(cut_times(&text, &[cut], &spoken), vec![Some(1_200)]);
    }

    #[test]
    fn letters_align_whatever_their_case_and_spacing() {
        let text: Vec<char> = "用 HUD 显示。CAD 模型".chars().collect();
        let spoken = words(&[
            ("用", 0),
            ("h", 100),
            ("u", 150),
            ("d", 200),
            ("显", 300),
            ("示", 400),
            ("。C", 900),
            (" A", 1_000),
            (" D", 1_100),
            ("模", 1_200),
        ]);
        let cut = text.iter().position(|&ch| ch == 'C').unwrap();
        assert_eq!(cut_times(&text, &[cut], &spoken), vec![Some(900)]);
    }

    #[test]
    fn a_cut_with_nothing_recognizable_after_it_is_untimed() {
        let text: Vec<char> = "你好。123".chars().collect();
        assert_eq!(
            cut_times(&text, &[4], &words(&[("你", 0), ("好", 100)])),
            vec![None]
        );
    }

    #[test]
    fn the_caption_heard_is_the_last_one_started_across_requests() {
        let mut timeline = CaptionTimeline::new(1_000);
        timeline.begin_request(0);
        timeline.push(0, 0, "一".to_string());
        timeline.push(0, 1_000, "二".to_string());
        timeline.begin_request(1);
        timeline.push(1, 0, "三".to_string());

        let heard = |request, samples| timeline.at(request, samples).map(|p| (p.index, p.text));
        assert_eq!(heard(0, 500), Some((0, "一".to_string())));
        assert_eq!(heard(0, 1_500), Some((1, "二".to_string())));
        // Indexed across the read, not per request.
        assert_eq!(heard(1, 10), Some((2, "三".to_string())));
        assert_eq!(heard(2, 10), None);
    }

    #[test]
    fn a_retried_request_places_its_captions_afresh() {
        let mut timeline = CaptionTimeline::new(1_000);
        timeline.begin_request(0);
        timeline.push(0, 0, "attempt one".to_string());
        timeline.begin_request(0);
        timeline.push(0, 0, "attempt two".to_string());
        let heard = timeline.at(0, 10).unwrap();
        assert_eq!((heard.index, heard.text.as_str()), (0, "attempt two"));
    }

    #[test]
    fn late_word_cuts_are_inserted_at_their_time_without_advancing_playback() {
        let mut timeline = CaptionTimeline::new(1000);
        timeline.replace_request(
            0,
            vec![(2000, "second sentence".into()), (0, "first part".into())],
        );
        assert_eq!(timeline.at(0, 1500).unwrap().text, "first part");
        timeline.replace_request(
            0,
            vec![
                (2000, "second sentence".into()),
                (0, "first part".into()),
                (1000, "second part".into()),
            ],
        );
        assert_eq!(timeline.at(0, 500).unwrap().text, "first part");
        assert_eq!(timeline.at(0, 1500).unwrap().text, "second part");
        assert_eq!(timeline.at(0, 2500).unwrap().text, "second sentence");
    }

    #[test]
    fn starts_never_go_backwards() {
        let mut timeline = CaptionTimeline::new(1_000);
        timeline.begin_request(0);
        timeline.push(0, 2_000, "first".to_string());
        timeline.push(0, 1_000, "second".to_string());
        assert_eq!(timeline.at(0, 1_500), None);
        assert_eq!(timeline.at(0, 2_000).unwrap().text, "second");
    }
}
