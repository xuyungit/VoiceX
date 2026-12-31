//! Short captions within large requests, timed by Microsoft speech boundary events.

use super::super::{caption_timeline, log_event};

#[derive(Debug, PartialEq)]
pub(super) enum Boundary {
    Sentence {
        start_ms: u64,
        duration_ms: u64,
        text: String,
    },
    Word {
        start_ms: u64,
        text: String,
    },
}

struct Sentence {
    start_ms: u64,
    end_ms: u64,
    written: Vec<char>,
    parts: Vec<String>,
    cuts: Vec<usize>,
    times: Vec<Option<u64>>,
    aligned_chars: usize,
}

pub(super) struct CaptionFeed<'a> {
    limit: usize,
    remaining_text: Option<&'a str>,
    sentences: Vec<Sentence>,
    words: Vec<(u64, String)>,
    new_word_chars: usize,
    new_sentence: bool,
}

impl<'a> CaptionFeed<'a> {
    pub(super) fn new(text: &'a str, limit: usize) -> Self {
        Self {
            limit: limit.max(1),
            remaining_text: Some(text),
            sentences: Vec::new(),
            words: Vec::new(),
            new_word_chars: 0,
            new_sentence: false,
        }
    }

    pub(super) fn read(&mut self, event: Boundary) {
        match event {
            Boundary::Sentence {
                start_ms,
                duration_ms,
                mut text,
            } => {
                if let Some(remaining) = self.remaining_text {
                    if let Some((written, rest)) = take_written_sentence(remaining, &text) {
                        self.remaining_text = Some(rest);
                        text = written.to_owned();
                    } else {
                        self.remaining_text = None;
                        log_event(
                            "microsoft_caption_text_mismatch",
                            &[("start_ms", start_ms.to_string())],
                        );
                    }
                }
                let parts = caption_timeline::sentence_cues(&text, self.limit);
                let cuts = caption_timeline::word_cuts(&parts);
                self.sentences.push(Sentence {
                    start_ms,
                    end_ms: start_ms.saturating_add(duration_ms),
                    written: text.chars().collect(),
                    parts,
                    times: vec![None; cuts.len()],
                    cuts,
                    aligned_chars: 0,
                });
                self.new_sentence = true;
            }
            Boundary::Word { start_ms, text } => {
                self.new_word_chars += text.chars().count();
                self.words.push((start_ms, text));
            }
        }
    }

    /// Revisit long-sentence cuts in batches, avoiding an alignment for every
    /// word. Sentence captions are placed immediately; the final frame flushes
    /// the last word batch. No equal-duration or character-rate estimates.
    pub(super) fn schedule(&mut self, finished: bool) -> Option<Vec<(u64, String)>> {
        if !finished && !self.new_sentence && self.new_word_chars < 64 {
            return None;
        }
        if finished
            && self.sentences.is_empty()
            && !self.words.is_empty()
            && let Some(text) = self.remaining_text.take()
        {
            self.read(Boundary::Sentence {
                start_ms: 0,
                duration_ms: u64::MAX,
                text: text.to_owned(),
            });
        }
        self.new_sentence = false;
        self.new_word_chars = 0;
        let mut schedule = Vec::new();
        let mut untimed = 0;
        for sentence in &mut self.sentences {
            if sentence.cuts.is_empty() {
                schedule.push((sentence.start_ms, sentence.parts[0].clone()));
                continue;
            }
            if sentence.times.iter().any(Option::is_none) {
                let spoken: Vec<(char, u64)> = self
                    .words
                    .iter()
                    .filter(|(ms, _)| *ms >= sentence.start_ms && *ms < sentence.end_ms)
                    .flat_map(|(ms, word)| word.chars().map(move |ch| (ch, *ms)))
                    .collect();
                if spoken.len() > sentence.aligned_chars {
                    sentence.aligned_chars = spoken.len();
                    let times =
                        caption_timeline::cut_times(&sentence.written, &sentence.cuts, &spoken);
                    for (placed, time) in sentence.times.iter_mut().zip(times) {
                        // Resolved cuts stay fixed as later words arrive.
                        if placed.is_none() {
                            *placed = time;
                        }
                    }
                }
            }
            untimed += sentence.times.iter().filter(|t| t.is_none()).count();
            schedule.extend(caption_timeline::timed_cues(
                &sentence.parts,
                sentence.start_ms,
                &sentence.times,
                finished,
            ));
        }
        if finished && untimed > 0 {
            log_event(
                "microsoft_caption_untimed",
                &[("boundaries", untimed.to_string())],
            );
        }
        Some(schedule)
    }
}

const OPENING_MARKS: &str = "([{<（［｛〈《「『【〔〖〘〚“‘«‹";
const CLOSING_MARKS: &str = ")]}>）］｝〉》」』】〕〗〙〛”’»›\"'";

/// Microsoft can omit brackets and quotes from its sentence text. Match the rest
/// against the request in order, then take the original spelling and marks.
fn take_written_sentence<'a>(source: &'a str, reported: &str) -> Option<(&'a str, &'a str)> {
    let is_anchor = |ch: char| {
        !ch.is_whitespace() && !OPENING_MARKS.contains(ch) && !CLOSING_MARKS.contains(ch)
    };
    let mut source_chars = source.char_indices().filter(|&(_, ch)| is_anchor(ch));
    let mut end = 0;
    for ch in reported.chars().filter(|&ch| is_anchor(ch)) {
        let (index, expected) = source_chars.next()?;
        if ch != expected {
            return None;
        }
        end = index + ch.len_utf8();
    }
    if end == 0 {
        return None;
    }

    // Closing marks immediately after the last matched character belong to
    // this subtitle. Leave any opening marks for the following subtitle.
    let tail = &source[end..];
    let rest = if tail.chars().any(is_anchor) {
        tail.trim_start_matches(|ch| CLOSING_MARKS.contains(ch))
    } else {
        ""
    };
    Some(source.split_at(source.len() - rest.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentence_text_restores_paired_marks_from_the_request() {
        let text = "注释（补充）。『留存。』 [Note.] \"Note.\" 书名《三体 》";
        let mut feed = CaptionFeed::new(text, 120);
        for (start_ms, text) in [
            (100, "注释（补充。"),
            (500, "留存。"),
            (900, "Note."),
            (1400, "Note."),
            (1800, "书名《三体"),
        ] {
            feed.read(Boundary::Sentence {
                start_ms,
                duration_ms: 300,
                text: text.into(),
            });
        }
        assert_eq!(
            feed.schedule(true).unwrap(),
            vec![
                (100, "注释（补充）。".into()),
                (500, "『留存。』".into()),
                (900, " [Note.]".into()),
                (1400, " \"Note.\"".into()),
                (1800, " 书名《三体 》".into()),
            ]
        );
    }

    #[test]
    fn interleaved_words_time_long_captions_and_preserve_spaces_and_numbers() {
        let text = "反力10.05千牛，English words with spaces。";
        let mut feed = CaptionFeed::new(text, 12);
        feed.read(Boundary::Word {
            start_ms: 100,
            text: "反力".into(),
        });
        feed.read(Boundary::Sentence {
            start_ms: 100,
            duration_ms: 5000,
            text: text.into(),
        });
        let first = feed.schedule(false).unwrap();
        assert_eq!(first[0], (100, "反力10.05千牛，".into()));
        for (ms, word) in [
            (300, "10.05千"),
            (700, "牛"),
            (1100, "English"),
            (2100, "words"),
            (2800, "with"),
            (3500, "spaces"),
        ] {
            feed.read(Boundary::Word {
                start_ms: ms,
                text: word.into(),
            });
        }
        let schedule = feed.schedule(true).unwrap();
        assert_eq!(
            schedule
                .iter()
                .map(|(_, text)| text.as_str())
                .collect::<String>(),
            text
        );
        assert_eq!(schedule[1].0, 1100);
        assert!(schedule.iter().all(|(_, text)| text.chars().count() <= 12));
    }

    #[test]
    fn word_only_frames_time_the_original_sentences() {
        let mut feed = CaptionFeed::new("你好。再见！", 120);
        for (start_ms, text) in [(100, "你好"), (1550, "再见")] {
            feed.read(Boundary::Word {
                start_ms,
                text: text.into(),
            });
        }
        assert_eq!(
            feed.schedule(true).unwrap(),
            vec![(0, "你好。".into()), (1550, "再见！".into())]
        );
    }

    #[test]
    fn normalized_words_align_without_inventing_times_for_unmatched_text() {
        let mut feed = CaptionFeed::new("增加10千牛。3组对比。", 6);
        feed.read(Boundary::Sentence {
            start_ms: 100,
            duration_ms: 4000,
            text: "增加10千牛。3组对比。".into(),
        });
        for (ms, word) in [(100, "增加"), (500, "十千牛"), (1500, "三组对比")] {
            feed.read(Boundary::Word {
                start_ms: ms,
                text: word.into(),
            });
        }
        let schedule = feed.schedule(true).unwrap();
        assert!(schedule.len() > 1);
        assert_eq!(schedule.last().unwrap().0, 1500);
        assert!(
            schedule
                .iter()
                .map(|(ms, _)| *ms)
                .all(|ms| [100, 500, 1500].contains(&ms))
        );
        let mut missing = CaptionFeed::new("你好。123", 3);
        missing.read(Boundary::Sentence {
            start_ms: 0,
            duration_ms: 1000,
            text: "你好。123".into(),
        });
        missing.read(Boundary::Word {
            start_ms: 100,
            text: "你好".into(),
        });
        assert_eq!(
            missing.schedule(true).unwrap(),
            vec![(0, "你好。123".into())]
        );
    }
}
