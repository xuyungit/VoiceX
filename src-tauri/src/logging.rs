pub use voicex_core::logging::preview;
#[cfg(test)]
use voicex_core::logging::PREVIEW_CHARS;
pub use voicex_desktop::diagnostics::{init, LOG_FILE_NAME};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_text_is_untouched_and_long_text_is_cut_and_marked() {
        assert_eq!(preview("hello"), "hello");
        assert_eq!(preview(""), "");

        let short: String = "a".repeat(PREVIEW_CHARS);
        assert_eq!(preview(&short), short, "a text of exactly the limit fits");

        let long: String = "a".repeat(PREVIEW_CHARS + 1);
        let cut = preview(&long);
        assert_eq!(cut.chars().count(), PREVIEW_CHARS + 1, "… marks the cut");
        assert!(cut.ends_with('…'));
        assert_eq!(cut.trim_end_matches('…'), short);
    }

    #[test]
    fn the_cut_counts_characters_not_bytes() {
        let text = "中文".repeat(PREVIEW_CHARS);
        let cut = preview(&text);
        assert!(cut.ends_with('…'));
        assert_eq!(cut.chars().count(), PREVIEW_CHARS + 1);
    }
}
