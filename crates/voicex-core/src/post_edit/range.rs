use super::diff;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

const MAX_UTF16_UNITS: usize = 16_384;
const MAX_START_BOUNDARY_GROWTH: isize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeError {
    TooLarge,
    InvalidSelection,
    BaselineTransformed,
    Ambiguous,
    TargetChanged,
    FieldCleared,
    BudgetExceeded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeEvidence {
    BeforeAfterVerified,
    PostAnchored,
}

/// Identity is an opaque token owned by the native observation worker. It must
/// include the worker's generation and identify a control, not just a PID.
pub struct Snapshot<'a> {
    pub target: u64,
    pub text: &'a str,
    /// Missing when the control provides text but no selection information.
    pub selection_utf16: Option<Range<usize>>,
}

// Preserve why a mapped span was rejected. An ambiguous alignment never
// reaches any of these cases.
pub(super) enum Projection<'a> {
    Text(&'a str),
    Empty,
    EndGrowth,
}

pub struct RangeTracker {
    target: u64,
    pub baseline: String,
    pub evidence: RangeEvidence,
    reference: String,
    range: Range<usize>,
    original_bytes: Range<usize>,
}

fn check_size(text: &str) -> Result<(), RangeError> {
    if text.encode_utf16().count() > MAX_UTF16_UNITS {
        Err(RangeError::TooLarge)
    } else {
        Ok(())
    }
}

/// Convert system offsets without splitting surrogate pairs or graphemes.
fn byte_offset(text: &str, offset: usize) -> Result<usize, RangeError> {
    let mut utf16 = 0;
    for (byte, grapheme) in text.grapheme_indices(true) {
        if utf16 == offset {
            return Ok(byte);
        }
        utf16 += grapheme.encode_utf16().count();
        if utf16 > offset {
            return Err(RangeError::InvalidSelection);
        }
    }
    if utf16 == offset {
        Ok(text.len())
    } else {
        Err(RangeError::InvalidSelection)
    }
}

fn unique_match(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    let first = haystack.find(needle)?;
    let next = first + haystack[first..].chars().next()?.len_utf8();
    if haystack[next..].contains(needle) {
        None
    } else {
        Some(first)
    }
}

fn grapheme_boundary(text: &str, offset: usize) -> bool {
    offset == text.len()
        || text
            .grapheme_indices(true)
            .any(|(index, _)| index == offset)
}

impl RangeTracker {
    pub(super) fn baseline_graphemes(&self) -> usize {
        self.range.len()
    }

    /// Verify that replacing the exact pre-injection selection explains the
    /// entire post-injection snapshot. No normalization is assumed here.
    pub fn from_before_after(
        before: &Snapshot<'_>,
        after: &Snapshot<'_>,
        injected: &str,
    ) -> Result<Self, RangeError> {
        if before.target != after.target {
            return Err(RangeError::TargetChanged);
        }
        check_size(before.text)?;
        check_size(after.text)?;
        check_size(injected)?;
        if injected.is_empty() {
            return Err(RangeError::InvalidSelection);
        }
        let (start, end) = if let Some(selection) = &before.selection_utf16 {
            if selection.start > selection.end {
                return Err(RangeError::InvalidSelection);
            }
            (
                byte_offset(before.text, selection.start)?,
                byte_offset(before.text, selection.end)?,
            )
        } else {
            // A value-only field supplies no caret. Prove a pure insertion by
            // removing its unique occurrence and checking both unchanged sides.
            let at = unique_match(after.text, injected).ok_or(RangeError::Ambiguous)?;
            if !grapheme_boundary(before.text, at) {
                return Err(RangeError::InvalidSelection);
            }
            (at, at)
        };
        let expected = format!(
            "{}{}{}",
            &before.text[..start],
            injected,
            &before.text[end..]
        );
        if expected != after.text {
            // A lone layout break in an empty rich editor may disappear on
            // insertion. This proves only a post-anchored match, never a
            // verified replacement. Do not trim either snapshot.
            if matches!(before.text, "\n" | "\r\n")
                && before.selection_utf16.is_some()
                && start == end
                && after.text == injected
            {
                return Self::from_post_anchored(after, injected);
            }
            return Err(RangeError::BaselineTransformed);
        }
        if !grapheme_boundary(after.text, start)
            || !grapheme_boundary(after.text, start + injected.len())
        {
            return Err(RangeError::Ambiguous);
        }
        Ok(Self::new(
            after.target,
            after.text,
            start..start + injected.len(),
            RangeEvidence::BeforeAfterVerified,
        ))
    }

    /// Without a pre-read, require a unique exact match ending at the caret.
    pub fn from_post_anchored(after: &Snapshot<'_>, injected: &str) -> Result<Self, RangeError> {
        check_size(after.text)?;
        check_size(injected)?;
        let selection = after
            .selection_utf16
            .as_ref()
            .ok_or(RangeError::Ambiguous)?;
        if selection.start != selection.end {
            return Err(RangeError::Ambiguous);
        }
        let caret = byte_offset(after.text, selection.end)?;
        let start = unique_match(after.text, injected).ok_or(RangeError::Ambiguous)?;
        if start + injected.len() != caret || !grapheme_boundary(after.text, start) {
            return Err(RangeError::Ambiguous);
        }
        Ok(Self::new(
            after.target,
            after.text,
            start..caret,
            RangeEvidence::PostAnchored,
        ))
    }

    fn new(target: u64, text: &str, range: Range<usize>, evidence: RangeEvidence) -> Self {
        let start = text[..range.start].graphemes(true).count();
        let length = text[range.clone()].graphemes(true).count();
        Self {
            target,
            baseline: text[range.clone()].to_string(),
            original_bytes: range,
            evidence,
            reference: text.to_string(),
            range: start..start + length,
        }
    }

    /// A rejected boundary insertion can still leave a previously confirmed
    /// correction intact. Never project this longer text into the original range.
    pub(super) fn appended_after(&self, snapshot: &Snapshot<'_>, confirmed: &str) -> bool {
        if self.original_bytes.end != self.reference.len() {
            return false;
        }
        let Some(tail) = snapshot
            .text
            .strip_prefix(&self.reference[..self.original_bytes.start])
            .and_then(|s| s.strip_prefix(confirmed))
        else {
            return false;
        };
        !tail.is_empty()
            && tail.len() <= confirmed.len()
            && !tail.contains(['\r', '\n'])
            && tail.chars().any(char::is_alphanumeric)
            && snapshot
                .selection_utf16
                .as_ref()
                .is_some_and(|s| s.start == s.end && s.end == snapshot.text.encode_utf16().count())
            && grapheme_boundary(snapshot.text, snapshot.text.len() - tail.len())
    }

    /// Project the original injection range onto the current field. A sampled
    /// backspace must not shrink the coordinate frame used for the next sample.
    /// At `range.start`, non-punctuation word replacements may grow by up to
    /// `MAX_START_BOUNDARY_GROWTH` graphemes; at `range.end`, net length growth
    /// is only accepted when it consists purely of trailing punctuation, so
    /// sentence continuation after editing the tail remains rejected.
    pub fn slice<'a>(&self, snapshot: &'a Snapshot<'_>) -> Result<&'a str, RangeError> {
        match self.project(snapshot)? {
            Projection::Text(text) => Ok(text),
            Projection::Empty | Projection::EndGrowth => Err(RangeError::Ambiguous),
        }
    }

    pub(super) fn project<'a>(
        &self,
        snapshot: &'a Snapshot<'_>,
    ) -> Result<Projection<'a>, RangeError> {
        if snapshot.target != self.target {
            return Err(RangeError::TargetChanged);
        }
        // The reference already passed the UTF-16 budget at construction.
        // Identical idle reads need no second pass over the whole field.
        let unchanged = snapshot.text == self.reference;
        if !unchanged {
            check_size(snapshot.text)?;
        }
        // Rich-text and web inputs report an emptied field as a line break
        // (e.g. "\n" after a chat app sends and clears its composer), or as
        // a zero-width caret anchor.
        if is_blank_text(snapshot.text) {
            return Err(RangeError::FieldCleared);
        }
        // The verified reference is already bounded and grapheme-aligned.
        if unchanged {
            return Ok(Projection::Text(
                &snapshot.text[self.original_bytes.clone()],
            ));
        }
        let (changes, mapped) =
            diff::track_changes(&self.reference, snapshot.text, self.range.clone()).map_err(
                |error| match error {
                    diff::TrackingError::Ambiguous => RangeError::Ambiguous,
                    diff::TrackingError::BudgetExceeded => RangeError::BudgetExceeded,
                },
            )?;
        let ref_offsets: Vec<_> = self
            .reference
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .chain(std::iter::once(self.reference.len()))
            .collect();
        let offsets: Vec<_> = snapshot
            .text
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .chain(std::iter::once(snapshot.text.len()))
            .collect();
        for change in changes {
            let old = &change.before;
            let delta = change.after.len() as isize - old.len() as isize;
            if old.is_empty() && (old.start == self.range.start || old.start == self.range.end) {
                let inserted =
                    &snapshot.text[offsets[change.after.start]..offsets[change.after.end]];
                if old.start != self.range.end {
                    return Err(RangeError::Ambiguous);
                }
                if !is_trailing_punctuation(inserted) {
                    return Ok(Projection::EndGrowth);
                }
            } else if old.end <= self.range.start || old.start >= self.range.end {
                // Outside the injection; it does not contribute to its edits.
            } else if old.start >= self.range.start && old.end <= self.range.end {
                if delta > 0 {
                    let old_text = &self.reference[ref_offsets[old.start]..ref_offsets[old.end]];
                    let new_text =
                        &snapshot.text[offsets[change.after.start]..offsets[change.after.end]];
                    if old.end == self.range.end {
                        if !allows_end_boundary_growth(old_text, old.len(), new_text) {
                            return Ok(Projection::EndGrowth);
                        }
                    } else if old.start == self.range.start
                        && (delta > MAX_START_BOUNDARY_GROWTH
                            || old_text
                                .chars()
                                .all(|c| is_blank(c) || is_trailing_punctuation_char(c))
                            || new_text
                                .chars()
                                .all(|c| is_blank(c) || is_trailing_punctuation_char(c)))
                    {
                        return Err(RangeError::Ambiguous);
                    }
                }
            } else {
                return Err(RangeError::Ambiguous);
            }
        }
        let (start, end) = (mapped.start, mapped.end);
        let slice = &snapshot.text[offsets[start]..offsets[end]];
        // Sending can leave surrounding content behind. An empty injection
        // may also be a temporary deletion before retyping. Keep observing
        // without replacing the last confirmed text in either case.
        Ok(if is_blank_text(slice) {
            Projection::Empty
        } else {
            Projection::Text(slice)
        })
    }
}

fn is_trailing_punctuation_char(c: char) -> bool {
    matches!(
        c,
        '.' | ','
            | '!'
            | '?'
            | ';'
            | ':'
            | '。'
            | '，'
            | '！'
            | '？'
            | '；'
            | '：'
            | '、'
            | '…'
            | '”'
            | '’'
            | '"'
            | '\''
            | ')'
            | '）'
            | '】'
            | ']'
            | '》'
            | '~'
            | '～'
    )
}

fn is_trailing_punctuation(text: &str) -> bool {
    !text.is_empty() && text.chars().all(is_trailing_punctuation_char)
}

fn allows_end_boundary_growth(old_text: &str, old_graphemes: usize, new_text: &str) -> bool {
    if is_trailing_punctuation(old_text) {
        return is_trailing_punctuation(new_text);
    }
    let trimmed = new_text.trim_end_matches(is_trailing_punctuation_char);
    trimmed.len() < new_text.len() && trimmed.graphemes(true).count() <= old_graphemes
}

/// Whitespace, or a zero-width character editors keep as a caret anchor in an
/// empty paragraph (Slate renders U+FEFF; others use U+200B). Neither is
/// content a user typed or dictated.
pub fn is_blank(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{2060}' | '\u{FEFF}'
        )
}

pub(crate) fn is_blank_text(text: &str) -> bool {
    text.chars().all(is_blank)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(text: &str, selection: Range<usize>) -> Snapshot<'_> {
        Snapshot {
            target: 1,
            text,
            selection_utf16: Some(selection),
        }
    }

    #[test]
    fn disappearing_layout_break_requires_an_exact_post_anchor() {
        let after = snap("反力", 2..2);
        for before in [snap("\n", 1..1), snap("\r\n", 0..0)] {
            let tracker = RangeTracker::from_before_after(&before, &after, "反力").unwrap();
            assert_eq!(tracker.evidence, RangeEvidence::PostAnchored);
            for bad in [snap("反力", 1..1), snap("反力", 0..2), snap("另反力", 3..3)] {
                assert!(RangeTracker::from_before_after(&before, &bad, "反力").is_err());
            }
        }
        for text in ["\n\n", " ", "原文", "\u{200B}", "\u{FFFC}"] {
            assert!(RangeTracker::from_before_after(&snap(text, 0..0), &after, "反力").is_err());
        }
    }

    #[test]
    fn value_only_fields_require_a_unique_proven_insertion() {
        let text_only = |text| Snapshot {
            target: 1,
            text,
            selection_utf16: None,
        };
        let after = text_only("返力");
        let before = text_only("前🙂后");
        let inserted = text_only("前🙂返力后");
        let tracker = RangeTracker::from_before_after(&before, &inserted, "返力").unwrap();
        assert_eq!(tracker.slice(&text_only("前🙂反力后")), Ok("反力"));
        for (old, new) in [
            ("前返力后", "前返力返力后"),
            ("前旧后", "前返力后"),
            ("前后", "前返力另"),
        ] {
            assert!(
                RangeTracker::from_before_after(&text_only(old), &text_only(new), "返力").is_err()
            );
        }
        assert!(matches!(
            RangeTracker::from_post_anchored(&after, "返力"),
            Err(RangeError::Ambiguous)
        ));
        let tracker = RangeTracker::from_before_after(&snap("", 0..0), &after, "返力").unwrap();
        assert_eq!(tracker.slice(&text_only("反力")), Ok("反力"));
    }

    #[test]
    fn verifies_selection_replacement_and_tracks_only_anchored_text() {
        let before = snap("前旧内容后", 1..4);
        let after = snap("前返利后", 3..3);
        let tracker = RangeTracker::from_before_after(&before, &after, "返利").unwrap();
        assert_eq!(tracker.slice(&snap("前反力后", 3..3)), Ok("反力"));
        assert_eq!(
            tracker.slice(&snap("前返利续写后", 5..5)),
            Err(RangeError::Ambiguous)
        );
        for cleared in ["", "\n", " \n", "\u{FEFF}", "\u{FEFF}\n", "\u{200B}"] {
            assert_eq!(
                tracker.slice(&snap(cleared, 0..0)),
                Err(RangeError::FieldCleared)
            );
        }
        assert_eq!(
            tracker.slice(&snap("前反力后前反力后", 3..3)),
            Err(RangeError::Ambiguous)
        );
    }

    #[test]
    fn rejects_split_emoji_repeated_matches_and_tail_continuation() {
        let before = snap("a👩‍💻b", 2..2);
        assert!(matches!(
            RangeTracker::from_before_after(&before, &snap("x", 0..0), "x"),
            Err(RangeError::InvalidSelection)
        ));
        assert!(matches!(
            RangeTracker::from_post_anchored(&snap("hi hi", 5..5), "hi"),
            Err(RangeError::Ambiguous)
        ));
        assert!(matches!(
            RangeTracker::from_post_anchored(&snap("aaa", 2..2), "aa"),
            Err(RangeError::Ambiguous)
        ));
        let tracker =
            RangeTracker::from_post_anchored(&snap("prefix hello", 12..12), "hello").unwrap();
        assert_eq!(
            tracker.slice(&snap("prefix hello more", 17..17)),
            Err(RangeError::Ambiguous)
        );
    }

    #[test]
    fn rejects_changed_target_and_transformed_baseline() {
        let before = snap("ab", 1..1);
        assert!(matches!(
            RangeTracker::from_before_after(&before, &snap("aXb", 2..2), "x"),
            Err(RangeError::BaselineTransformed)
        ));
        let other = Snapshot {
            target: 2,
            text: "axb",
            selection_utf16: Some(2..2),
        };
        assert!(matches!(
            RangeTracker::from_before_after(&before, &other, "x"),
            Err(RangeError::TargetChanged)
        ));
    }

    #[test]
    fn tracks_empty_fields_and_tail_corrections_but_rejects_mixed_continuation() {
        for (before, selection, after, edited) in [
            ("", 0..0, "支座返力", "支座反力"),
            ("原文：", 3..3, "原文：支座返力", "原文：支座反力"),
        ] {
            let tracker = RangeTracker::from_before_after(
                &snap(before, selection),
                &snap(after, 0..0),
                "支座返力",
            )
            .unwrap();
            assert_eq!(tracker.slice(&snap(edited, 0..0)), Ok("支座反力"));
        }
        let tracker = RangeTracker::from_before_after(
            &snap("前后", 1..1),
            &snap("前支座返力后", 5..5),
            "支座返力",
        )
        .unwrap();
        assert_eq!(
            tracker.slice(&snap("前支座反力另外补一句后", 10..10)),
            Err(RangeError::Ambiguous)
        );
    }

    #[test]
    fn maps_unrelated_prefix_edits_and_rejects_changes_across_the_boundary() {
        let tracker = RangeTracker::from_before_after(
            &snap("前文：后文", 3..3),
            &snap("前文：测试后文", 5..5),
            "测试",
        )
        .unwrap();
        assert_eq!(tracker.slice(&snap("新的前文：测试后文", 0..0)), Ok("测试"));
        assert_eq!(tracker.slice(&snap("新的前文：测式后文", 0..0)), Ok("测式"));
        assert_eq!(
            tracker.slice(&snap("新的前文后文", 0..0)),
            Err(RangeError::Ambiguous)
        );
    }

    #[test]
    fn repeated_characters_or_phrases_cannot_assign_a_deletion_to_either_side() {
        for (before, after, injected, selection, edited) in [
            ("AX", "AXX", "X", 2..2, "AX"),
            ("ab", "abab", "ab", 2..2, "ab"),
        ] {
            let tracker = RangeTracker::from_before_after(
                &snap(before, selection),
                &snap(after, 0..0),
                injected,
            )
            .unwrap();
            assert_eq!(
                tracker.slice(&snap(edited, 0..0)),
                Err(RangeError::Ambiguous)
            );
        }
    }

    #[test]
    fn backspace_then_retype_recovers_the_original_injection_boundary() {
        let tracker =
            RangeTracker::from_before_after(&snap("", 0..0), &snap("支座返力", 4..4), "支座返力")
                .unwrap();
        assert_eq!(tracker.slice(&snap("支座返", 3..3)), Ok("支座返"));
        assert_eq!(tracker.slice(&snap("支座反力", 4..4)), Ok("支座反力"));
        assert_eq!(
            tracker.slice(&snap("支座反力，继续写", 8..8)),
            Err(RangeError::Ambiguous)
        );
    }

    #[test]
    fn allows_boundary_word_growth_and_trailing_punctuation_without_accepting_continuation() {
        let tracker = RangeTracker::from_before_after(
            &snap("前后", 1..1),
            &snap("前支座返力后", 5..5),
            "支座返力",
        )
        .unwrap();
        assert_eq!(
            tracker.slice(&snap("前混凝土反力后", 6..6)),
            Ok("混凝土反力")
        );
        assert_eq!(
            tracker.slice(&snap("前支座反弹力后", 6..6)),
            Ok("支座反弹力")
        );
        assert_eq!(
            tracker.slice(&snap("前支座反力。后", 6..6)),
            Ok("支座反力。")
        );
        assert_eq!(
            tracker.slice(&snap("前支座反力继续写后", 8..8)),
            Err(RangeError::Ambiguous)
        );
        let tail_edit =
            RangeTracker::from_before_after(&snap("", 0..0), &snap("支座返利", 4..4), "支座返利")
                .unwrap();
        assert_eq!(tail_edit.slice(&snap("支座反力。", 5..5)), Ok("支座反力。"));
        assert_eq!(
            tail_edit.slice(&snap("支座反力继续写", 7..7)),
            Err(RangeError::Ambiguous)
        );
        let punctuated = RangeTracker::from_before_after(
            &snap("", 0..0),
            &snap("今天开会。", 5..5),
            "今天开会。",
        )
        .unwrap();
        assert_eq!(
            punctuated.slice(&snap("今天开会，我们讨论", 9..9)),
            Err(RangeError::Ambiguous)
        );
    }
}
