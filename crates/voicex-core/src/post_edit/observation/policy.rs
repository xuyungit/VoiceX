//! Decide whether the last confirmed version still belongs to this dictation.
//! Reuse the observer's snapshots and alignment without retaining another draft.
use super::{EndReason, Observation, ObservationResult, Snapshot};
use crate::post_edit::diff::{Change, NetEdits};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    NoEdit,
    Unresolved,
    Discontinuous,
    History,
    /// A localized lexical change, not evidence of a recognition error.
    LocalReplacement,
}

impl Decision {
    pub fn accepts(self) -> bool {
        matches!(self, Self::History | Self::LocalReplacement)
    }
}

#[derive(Default, PartialEq)]
enum Span {
    #[default]
    Present,
    Empty,
    Appended,
}

#[derive(Default)]
pub(super) struct Evidence {
    span: Span,
    broken: bool,
    local: bool,
}

impl Evidence {
    pub(super) fn empty_span(&mut self, unresolved: bool) {
        // Do not turn an earlier failed read or IME interruption into a send.
        // A verified extension can disappear together with the dictation.
        self.broken |= unresolved && self.span == Span::Present;
        self.span = Span::Empty;
    }

    pub(super) fn nonempty_or_unknown(&mut self) {
        // Any later content could belong to the next message, even when the
        // editor, caret and length all match.
        self.broken |= self.span == Span::Empty;
        self.span = Span::Present;
    }

    pub(super) fn changed(
        &mut self,
        original: &[&str],
        text: &[&str],
        edits: NetEdits,
        changes: &[Change],
        previous: Option<(&str, NetEdits)>,
    ) {
        let replaced = edits.deletions + edits.substitutions;
        let retained = edits.baseline_graphemes - replaced;
        // Count context on both sides of the comparison. A provider capable
        // of detecting resets may still skip the empty frame entirely.
        if self.broken {
            return;
        }
        self.local = false;
        if retained < 2 || replaced > retained || edits.insertions + edits.substitutions > retained
        {
            // A series of small substitutions may eventually replace almost
            // everything. These rewrites are for history only.
            self.broken = !previous.is_some_and(|(last, prior)| {
                progressive_rewrite(original, text, edits, last, prior)
            });
            return;
        }
        // A sentence may vanish alongside a correction elsewhere.
        if changes.iter().any(|change| {
            change.after.is_empty()
                && original[change.before.clone()]
                    .iter()
                    .flat_map(|g| g.chars())
                    .any(|c| matches!(c, '。' | '！' | '？' | '!' | '?' | '\n' | '\r' | '.'))
        }) {
            self.broken = true;
            return;
        }
        let [change] = changes else { return };
        // Shape only. Keep punctuation, numeric-only edits and multiple spans
        // out of the lexical subset. No token pair is retained.
        self.local = !change.before.is_empty()
            && !change.after.is_empty()
            && change.before.len().max(change.after.len()) <= 8
            && lexical(
                original[change.before.clone()]
                    .iter()
                    .flat_map(|g| g.chars()),
            )
            && lexical(text[change.after.clone()].iter().flat_map(|g| g.chars()));
    }
}

// Only inspect an otherwise rejected rewrite. No second alignment: each
// previously changed position must survive, with one new short run beside
// or between unchanged positions. Reject shifts and a jump to a fresh draft.
fn progressive_rewrite(
    original: &[&str],
    text: &[&str],
    edits: NetEdits,
    last: &str,
    prior: NetEdits,
) -> bool {
    if prior.insertions + prior.deletions + edits.insertions + edits.deletions != 0
        || prior.substitutions < 2
        || edits.substitutions <= prior.substitutions
    {
        return false;
    }
    let added = edits.substitutions - prior.substitutions;
    if added > 3 || added * 3 > original.len() {
        return false;
    }
    let mut span = None;
    for (i, old) in last.graphemes(true).enumerate() {
        if old != text[i] {
            if old != original[i] || i >= *span.get_or_insert(i) + added {
                return false;
            }
        }
    }
    span.is_some()
}

fn lexical(chars: impl Iterator<Item = char>) -> bool {
    let mut letter = false;
    for c in chars {
        if !c.is_alphanumeric() {
            return false;
        }
        letter |= c.is_alphabetic();
    }
    letter
}

impl Observation {
    pub(super) fn note_end_growth(&mut self, snapshot: &Snapshot<'_>) {
        let continuous = !self.unresolved || self.evidence.span == Span::Appended;
        self.evidence.nonempty_or_unknown();
        if !continuous || self.evidence.broken {
            return;
        }
        let Some(version) = &self.confirmed else {
            return;
        };
        if version.edits.substitutions > 0
            && version.edits.deletions == 0
            && version.read_at >= self.stable_at
            && version.text == self.last
            // Replacing the last grapheme and extending it cannot be separated.
            && version.text.graphemes(true).next_back()
                == self.original_text().graphemes(true).next_back()
            && self.tracker.appended_after(snapshot, &version.text)
        {
            self.evidence.span = Span::Appended;
        }
    }

    /// Only the current, attributable version may enter automatic history.
    pub fn decision(&self, result: &ObservationResult) -> Decision {
        let end = result.reason;
        let Some(candidate) = &result.confirmed else {
            return Decision::NoEdit;
        };
        if candidate.text == self.original_text() {
            return Decision::NoEdit;
        }
        if self.evidence.broken {
            return Decision::Discontinuous;
        }
        // Only an explicit clear can close a continuation. A focus change,
        // failed read or later edit must not resurrect the earlier version.
        let continued = self.evidence.span == Span::Appended && end == EndReason::FieldCleared;
        let empty = self.evidence.span == Span::Empty;
        if !matches!(
            end,
            EndReason::Timeout
                | EndReason::FocusLeft
                | EndReason::NextRecording
                | EndReason::NextInjection
                | EndReason::FieldCleared
                | EndReason::TargetChanged
                | EndReason::RangeAmbiguous
        ) || (end == EndReason::RangeAmbiguous && !empty)
            || (self.unresolved && !empty && !continued)
            || (self.notified && end != EndReason::FieldCleared && !empty)
            || candidate.text != self.last
            || candidate.read_at < self.stable_at
        {
            return Decision::Unresolved;
        }
        if self.evidence.local {
            Decision::LocalReplacement
        } else {
            Decision::History
        }
    }
}
