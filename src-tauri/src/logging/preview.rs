/// Maximum number of characters in an opt-in diagnostic preview.
pub const PREVIEW_CHARS: usize = 120;

/// The first [`PREVIEW_CHARS`] characters of `text`, marked with `…` when it
/// was cut. Truncation does not redact sensitive values.
pub fn preview(text: &str) -> String {
    let mut s: String = text.chars().take(PREVIEW_CHARS).collect();
    if text.chars().count() > PREVIEW_CHARS {
        s.push('…');
    }

    s
}
