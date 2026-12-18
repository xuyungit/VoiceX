//! X-ASR's Chinese tokens include the SentencePiece word-start marker.
//! sherpa-onnx 2.0.4 accepts pre-tokenized phrases in its per-stream API.
use std::{collections::HashSet, ffi::CString};

pub(super) struct Vocabulary {
    tokens: HashSet<String>,
    max_bytes: usize,
}

impl Vocabulary {
    pub fn new(table: &str) -> Self {
        let tokens: HashSet<_> = table
            .lines()
            .filter_map(|line| line.split_once(' ').map(|(piece, _)| piece.to_owned()))
            .collect();
        let max_bytes = tokens.iter().map(String::len).max().unwrap_or_default();
        Self { tokens, max_bytes }
    }

    pub fn encode(&self, words: &[String], score: f32) -> Result<Option<CString>, String> {
        if words.is_empty() {
            return Ok(None);
        }
        if !super::HOTWORD_SCORES.contains(&score) {
            return Err("Invalid X-ASR hotword score".into());
        }
        let mut lines = Vec::new();
        for word in words {
            if let Some(phrase) = self.phrase(word) {
                // As in Vibe XASR, avoid over-boosting pure English phrases.
                let score = if word.split_whitespace().all(str::is_ascii) {
                    score.min(2.5)
                } else {
                    score
                };
                lines.push(format!("{phrase} :{score}"));
            }
        }
        if lines.len() < words.len() {
            log::debug!(
                "X-ASR: {} of {} dictionary entries encodable",
                lines.len(),
                words.len()
            );
        }
        if lines.is_empty() {
            return Ok(None);
        }
        CString::new(lines.join("\n"))
            .map(Some)
            .map_err(|e| e.to_string())
    }

    // Never pass raw dictionary text to the native parser: '/', ':', '#' and
    // '@' have special meanings there. Skip the entire entry if any part is OOV.
    fn phrase(&self, word: &str) -> Option<String> {
        let mut rest = word.trim();
        let mut pieces = Vec::new();
        while let Some(ch) = rest.chars().next() {
            if ch.is_ascii_alphabetic() {
                let len = rest.bytes().take_while(u8::is_ascii_alphabetic).count();
                let english = format!("▁{}", &rest[..len]);
                let mut suffix = english.as_str();
                while !suffix.is_empty() {
                    let max = suffix.len().min(self.max_bytes);
                    let piece = (1..=max)
                        .rev()
                        .filter_map(|n| suffix.get(..n))
                        .find(|piece| self.tokens.contains(*piece))?;
                    pieces.push(piece.to_owned());
                    suffix = &suffix[piece.len()..];
                }
                rest = &rest[len..];
            } else {
                if !matches!(ch, '一'..='鿿') {
                    return None;
                }
                let piece = format!("▁{ch}");
                if !self.tokens.contains(&piece) {
                    return None;
                }
                pieces.push(piece);
                rest = &rest[ch.len_utf8()..];
            }
            rest = rest.trim_start();
        }
        (!pieces.is_empty()).then(|| pieces.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strong_boost_only_caps_english_entries() {
        let vocab = Vocabulary::new("▁反 1\n▁力 2\n▁voice 3\nX 4");
        let words = ["反力", "voiceX", "voiceX 反力"].map(String::from);
        let encoded = vocab.encode(&words, 5.).unwrap().unwrap();
        assert_eq!(
            encoded.to_str().unwrap(),
            "▁反 ▁力 :5\n▁voice X :2.5\n▁voice X ▁反 ▁力 :5"
        );
        assert!(vocab.encode(&words, 7.).is_err());
    }

    #[test]
    fn whole_phrases_only_and_no_native_control_syntax() {
        let vocab = Vocabulary::new("▁反 1\n▁力 2\n▁voice 3\nX 4\n▁v 5");
        let words = [
            "反力",
            "voiceX 反力",
            "力态孪生",
            "反力/反",
            "力 :9",
            "反#5",
            "反@力",
        ]
        .map(String::from);
        let encoded = vocab.encode(&words, 1.5).unwrap().unwrap();
        assert_eq!(
            encoded.to_str().unwrap(),
            "▁反 ▁力 :1.5\n▁voice X ▁反 ▁力 :1.5"
        );
        assert!(vocab.encode(&words[2..], 1.).unwrap().is_none());
        assert!(vocab.encode(&words, f32::NAN).is_err());
    }
}
