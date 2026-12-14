//! Build display ranges off the UI thread with the observer's alignment algorithm.
use crate::post_edit::{
    diff,
    records::{self, ListedRecord},
};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

pub struct Page {
    pub rows: Vec<Pair>,
    pub more: bool,
    pub save_failed: bool,
}
pub struct Pair {
    pub entry: ListedRecord,
    pub diff: Comparison,
}
pub struct Comparison {
    pub full: Lines,
    pub short: Option<Lines>,
}
#[derive(Default)]
pub struct Line {
    pub text: String,
    /// UTF-8 ranges. True marks added text.
    pub marks: Vec<(Range<usize>, bool)>,
}
#[derive(Default)]
pub struct Lines {
    pub original: Option<Line>,
    pub edited: Line,
}
impl Line {
    fn mark(&mut self, value: &str, added: bool) {
        if !value.is_empty() {
            let start = self.text.len();
            self.text.push_str(value);
            self.marks.push((start..self.text.len(), added));
        }
    }
}
impl Lines {
    fn same(&mut self, text: &str) {
        self.edited.text.push_str(text);
        if let Some(original) = &mut self.original {
            original.text.push_str(text);
        }
    }
}
impl Comparison {
    pub fn new(before: &str, after: &str) -> Self {
        let plain = || Self {
            full: Lines {
                original: Some(Line {
                    text: before.into(),
                    ..Default::default()
                }),
                edited: Line {
                    text: after.into(),
                    ..Default::default()
                },
            },
            short: None,
        };
        if !diff::within_text_budget(before) || !diff::within_text_budget(after) {
            return plain();
        }
        let sides = [before, after].map(|v| v.split_word_bounds().collect::<Vec<_>>());
        let [old, new] = &sides;
        let Ok((_, changes)) = diff::align(old, new) else {
            return plain();
        };
        let [a, b] = sides.each_ref().map(|tokens| {
            let mut end = 0;
            std::iter::once(0)
                .chain(tokens.iter().map(|t| {
                    end += t.len();
                    end
                }))
                .collect::<Vec<_>>()
        });
        let mut spans: Vec<diff::Change> = vec![];
        let weight = |d: &diff::Change| {
            before[a[d.before.start]..a[d.before.end]]
                .graphemes(true)
                .count()
                .max(
                    after[b[d.after.start]..b[d.after.end]]
                        .graphemes(true)
                        .count(),
                )
        };
        // Match the original history view's grouping of adjacent corrections.
        for d in changes {
            if let Some(prev) = spans.last_mut() {
                let gap = &before[a[prev.before.end]..a[d.before.start]];
                let n = gap.graphemes(true).count();
                if n <= 2 && !gap.contains('\n') && n <= weight(prev) && n <= weight(&d) {
                    prev.before.end = d.before.end;
                    prev.after.end = d.after.end;
                    continue;
                }
            }
            spans.push(d);
        }
        let changes = spans;
        let changed: usize = changes.iter().map(weight).sum();
        let length = before
            .graphemes(true)
            .count()
            .max(after.graphemes(true).count());
        let stacked = changed * 10 > 4 * length;
        let build = |collapse: bool| {
            let mut lines = Lines {
                original: stacked.then(Line::default),
                ..Default::default()
            };
            let mut cursor = 0;
            let equal = |lines: &mut Lines, start: usize, end: usize| {
                let left = if start == 0 { 0 } else { 30 };
                let right = if end == a.len() - 1 { 0 } else { 30 };
                let text = &before[a[start]..a[end]];
                if collapse && text.graphemes(true).count() > left + right {
                    let l = text
                        .grapheme_indices(true)
                        .nth(left)
                        .map_or(text.len(), |(i, _)| i);
                    let r = if right == 0 {
                        text.len()
                    } else {
                        text.grapheme_indices(true).nth_back(right - 1).unwrap().0
                    };
                    lines.same(&text[..l]);
                    lines.same(" … ");
                    lines.same(&text[r..]);
                } else {
                    lines.same(text);
                }
            };
            for d in &changes {
                equal(&mut lines, cursor, d.before.start);
                let old = &before[a[d.before.start]..a[d.before.end]];
                let new = &after[b[d.after.start]..b[d.after.end]];
                lines
                    .original
                    .as_mut()
                    .unwrap_or(&mut lines.edited)
                    .mark(old, false);
                lines.edited.mark(new, true);
                cursor = d.before.end;
            }
            equal(&mut lines, cursor, a.len() - 1);
            lines
        };
        let full = build(false);
        let long = length > 180 || before.lines().count() > 4 || after.lines().count() > 4;
        let short = (long && !changes.is_empty())
            .then(|| build(true))
            .filter(|s| s.edited.text != full.edited.text);
        Self { full, short }
    }
}
pub fn load(offset: usize, count: usize) -> Result<Page, String> {
    let mut rows = Vec::new();
    let mut save_failed = false;
    while rows.len() <= count {
        let n = (count + 1 - rows.len()).min(100);
        let page =
            records::list(n as u32, (offset + rows.len()) as u32).map_err(|e| e.to_string())?;
        save_failed |= page.save_error.is_some();
        let last = page.records.len() < n;
        rows.extend(page.records);
        if last {
            break;
        }
    }
    let more = rows.len() > count;
    rows.truncate(count);
    let rows = rows
        .into_iter()
        .map(|entry| {
            let diff = Comparison::new(&entry.record.original_text, &entry.record.edited_text);
            Pair { entry, diff }
        })
        .collect();
    Ok(Page {
        rows,
        more,
        save_failed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn marks_complete_graphemes_and_keeps_changes_visible_in_long_text() {
        let prefix = "之前".repeat(120);
        let changed = Comparison::new(
            &format!("{prefix}支座返力👩‍💻"),
            &format!("{prefix}支座反力👩‍💻"),
        );
        let line = &changed.short.unwrap().edited;
        let marks: Vec<_> = line
            .marks
            .iter()
            .map(|(r, add)| (&line.text[r.clone()], *add))
            .collect();
        assert_eq!(marks, [("返", false), ("反", true)]);
        assert!(line.text.ends_with("力👩‍💻"));
        assert!(line.text.starts_with(" … "));
        let english = Comparison::new("请使用 cloud code", "请使用 Claude Code");
        assert_eq!(english.full.original.unwrap().text, "请使用 cloud code");
        assert_eq!(english.full.edited.marks.len(), 1);
        let rewrite = Comparison::new("🔴旧文", "🟢新版");
        assert_eq!(rewrite.full.original.unwrap().text, "🔴旧文");
        assert_eq!(rewrite.full.edited.text, "🟢新版");
    }
}
