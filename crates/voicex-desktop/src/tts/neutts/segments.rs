//! Partition the original string. The main preset supplies the language;
//! no dictionary, transliteration or text rewriting is performed here.
use regex::Regex;
use std::sync::LazyLock;

#[derive(Debug, PartialEq)]
pub(super) struct Part<'a> {
    pub english: bool,
    pub text: &'a str,
}

fn letter(ch: char) -> bool {
    ch.is_ascii_alphabetic() || matches!(ch,'Ａ'..='Ｚ'|'ａ'..='ｚ')
}
pub(super) fn parts(text: &str, dual: bool) -> Vec<Part<'_>> {
    if !dual {
        return vec![Part {
            english: false,
            text,
        }];
    }
    static TOKEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[\p{Latin}\p{M}\p{Nd}_+./\\():@#'’~\-]+").unwrap());
    let mut out = Vec::new();
    let mut start = 0;
    let mut last = 0;
    let mut active = false;
    for m in TOKEN.find_iter(text) {
        let word = m.as_str();
        let english = word.chars().any(letter)
            && word
                .chars()
                .all(|ch| ch.is_ascii() || letter(ch) || matches!(ch, '０'..='９' | '’'));
        let gap = &text[last..m.start()];
        if active && (!english || gap.contains(char::is_alphanumeric)) {
            if gap.chars().all(|c| matches!(c, ' ' | '\t'))
                && word.bytes().all(|c| c.is_ascii_digit() || c == b'.')
            {
                last = m.end();
                continue;
            }
            let cut = last + gap.find(char::is_alphanumeric).unwrap_or(gap.len());
            out.push(Part {
                english: true,
                text: &text[start..cut],
            });
            start = cut;
            active = false;
        }
        if english && !active {
            if text[start..m.start()].contains(char::is_alphanumeric) {
                out.push(Part {
                    english: false,
                    text: &text[start..m.start()],
                });
                start = m.start();
            }
            active = true;
        }
        last = m.end();
    }
    if active {
        let end = text[last..]
            .find(char::is_alphanumeric)
            .map_or(text.len(), |n| last + n);
        out.push(Part {
            english: true,
            text: &text[start..end],
        });
        start = end;
    }
    if start < text.len() {
        out.push(Part {
            english: false,
            text: &text[start..],
        })
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_and_code_keep_their_spelling() {
        for (text, expected) in [
            (
                "按 Ctrl+C 复制 src/audio.rs 的 read_audio_buffer。",
                vec!["Ctrl+C", "src/audio.rs", "read_audio_buffer。"],
            ),
            (
                "打开 Settings，选择 Text to Speech，然后按 Esc 停止。",
                vec!["Settings，", "Text to Speech，", "Esc"],
            ),
            (
                "東京大学でmacOSとWindows 11を使う。",
                vec!["macOS", "Windows 11"],
            ),
            (
                "Settings 메뉴를 열고 openSettings() 호출",
                vec!["Settings", "openSettings()"],
            ),
            ("请在12:30读完12.5%和 café", vec![]),
            (
                "Please check the microphone.",
                vec!["Please check the microphone."],
            ),
        ] {
            let spans = parts(text, true);
            assert_eq!(spans.iter().map(|p| p.text).collect::<String>(), text);
            assert_eq!(
                spans
                    .iter()
                    .filter(|p| p.english)
                    .map(|p| p.text.trim())
                    .collect::<Vec<_>>(),
                expected
            );
            assert_eq!(
                parts(text, false),
                [Part {
                    english: false,
                    text
                }]
            );
        }
    }
}
