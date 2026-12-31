fn is_cjk_or_fullwidth(ch: char) -> bool {
    matches!(
        ch,
        '\u{3000}'..='\u{303F}'
            | '\u{3040}'..='\u{30FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FF00}'..='\u{FFEF}'
    )
}

/// Join independently formatted segments without adding spaces within CJK text.
pub(super) fn append_segment(out: &mut String, segment: &str) {
    let part = segment.trim();
    if let (Some(prev), Some(next)) = (out.chars().next_back(), part.chars().next()) {
        if !prev.is_whitespace() && !is_cjk_or_fullwidth(prev) && !is_cjk_or_fullwidth(next) {
            out.push(' ');
        }
    }
    out.push_str(part);
}

/// Coli and Qwen can send either the full transcript or just the next segment.
/// Only a confirmed segment or an explicit flush advances the committed prefix.
#[derive(Default)]
pub(super) struct TranscriptAccumulator {
    committed: String,
    pending: String,
}

impl TranscriptAccumulator {
    /// Byte offset of the interim text in the combined UTF-8 result.
    pub(super) fn committed_len(&self) -> usize {
        self.committed.len()
    }

    fn replace_pending(&mut self, incoming: &str) {
        self.pending.clear();
        if let Some(tail) = incoming.strip_prefix(&self.committed) {
            self.pending.push_str(tail);
        } else if !self.committed.ends_with(incoming) {
            self.pending.push_str(incoming);
        }
    }

    pub(super) fn push_partial(&mut self, text: &str) -> Option<String> {
        let incoming = text.trim();
        if incoming.is_empty() {
            return None;
        }
        self.replace_pending(incoming);
        Some(self.preview())
    }

    /// A numbered item is always a new segment, even if it repeats the
    /// previous sentence verbatim. Preserve spaces across the item boundary.
    pub(super) fn set_item(&mut self, text: &str, stash: &str) {
        self.pending.clear();
        self.pending.push_str(text);
        self.pending.push_str(stash);
    }

    pub(super) fn preview(&self) -> String {
        [&self.committed[..], &self.pending[..]].concat()
    }

    /// Both segment finals and Qwen's session.finished can supply the final text.
    pub(super) fn finish_with_text(&mut self, text: &str) -> Option<String> {
        let incoming = text.trim();
        if !incoming.is_empty() {
            self.replace_pending(incoming);
        }
        self.flush_pending()
    }

    pub(super) fn flush_pending(&mut self) -> Option<String> {
        if self.pending.is_empty() {
            return None;
        }
        self.committed.push_str(&self.pending);
        self.pending.clear();
        Some(self.committed.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::TranscriptAccumulator;

    #[test]
    fn partial_can_shrink_without_moving_the_committed_boundary() {
        let mut t = TranscriptAccumulator::default();
        assert_eq!(t.finish_with_text(" 你好。 ").as_deref(), Some("你好。"));
        assert_eq!(t.push_partial("你好。再见").as_deref(), Some("你好。再见"));
        let shorter = t.push_partial("再").unwrap();
        assert_eq!(shorter, "你好。再");
        assert_eq!(&shorter[..t.committed_len()], "你好。");
        assert!(t.push_partial(" ").is_none());
        assert_eq!(t.finish_with_text("").as_deref(), Some("你好。再"));
        assert!(t.flush_pending().is_none());
    }

    #[test]
    fn finals_replace_hypotheses_and_suppress_replayed_text() {
        let mut t = TranscriptAccumulator::default();
        t.push_partial("你好");
        assert_eq!(t.finish_with_text("你好世界").as_deref(), Some("你好世界"));
        assert_eq!(t.finish_with_text("！").as_deref(), Some("你好世界！"));
        assert_eq!(
            t.finish_with_text("你好世界！🙂").as_deref(),
            Some("你好世界！🙂")
        );
        t.push_partial("尚未确认");
        assert!(t.finish_with_text("！🙂").is_none());
        assert!(t.flush_pending().is_none());
        assert!(t.finish_with_text("你好世界！🙂").is_none());
    }

    #[test]
    fn flush_uses_only_the_latest_tail_including_deliberate_repetitions() {
        let mut t = TranscriptAccumulator::default();
        assert_eq!(t.finish_with_text("好").as_deref(), Some("好"));
        assert_eq!(t.push_partial("好好").as_deref(), Some("好好"));
        assert_eq!(t.flush_pending().as_deref(), Some("好好"));
        assert_eq!(t.push_partial("好").as_deref(), Some("好好"));
        assert!(t.flush_pending().is_none());
    }
}
