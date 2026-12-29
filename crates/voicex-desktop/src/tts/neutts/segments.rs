//! Voice routing and speech-only pronunciation. Captions keep the original text.
use regex::Regex;
use std::{borrow::Cow, sync::LazyLock};

static TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\p{Latin}\p{M}\p{Nd}_+./\\():@#'’~\-]+").unwrap());

#[derive(Debug, PartialEq)]
pub(super) struct Part<'a> {
    pub english: bool,
    pub text: &'a str,
}

fn letter(ch: char) -> bool {
    ch.is_ascii_alphabetic() || matches!(ch,'Ａ'..='Ｚ'|'ａ'..='ｚ')
}

// NeuTTS 2.0.1's Chinese normaliser spells acronyms of two or more
// letters. Use its letter names for isolated Chinese labels as well.
// Match whole tokens so a filename, shortcut or English phrase stays intact.
pub(super) fn chinese_labels(text: &str) -> Cow<'_, str> {
    #[rustfmt::skip]
    const NAMES: [&str; 26] = [
        "诶", "比", "西", "迪", "伊", "艾弗", "吉", "艾奇", "艾", "杰", "凯", "艾勒", "艾姆",
        "恩", "欧", "皮", "丘", "艾尔", "艾斯", "提", "优", "维", "达不溜", "艾克斯", "歪", "贼",
    ];
    let mut spoken = String::new();
    let mut start = 0;
    for m in TOKEN.find_iter(text) {
        let token = m.as_str().trim_end_matches(['.', ':']);
        let label = token
            .strip_prefix('(')
            .and_then(|s| s.strip_suffix(')'))
            .unwrap_or(token);
        let mut chars = label.chars();
        let Some(ch) = chars.next().filter(|c| letter(*c)) else {
            continue;
        };
        if chars.next().is_some() {
            continue;
        }
        let left = text[..m.start()]
            .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '（' | '“' | '「'))
            .chars()
            .next_back();
        let right = text[m.end()..]
            .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '）' | '”' | '」'))
            .chars()
            .next();
        let han = |c| matches!(c, '\u{3400}'..='\u{9fff}' | '\u{20000}'..='\u{323af}');
        if !(left.is_some_and(han) || right.is_some_and(han))
            || left.is_some_and(letter)
            || right.is_some_and(letter)
        {
            continue;
        }
        let offset = m.start() + usize::from(token.starts_with('('));
        let ascii = if ch.is_ascii() {
            ch as u8
        } else {
            (ch as u32 - 0xfee0) as u8
        };
        spoken.push_str(&text[start..offset]);
        spoken.push_str(NAMES[(ascii.to_ascii_uppercase() - b'A') as usize]);
        start = offset + ch.len_utf8();
    }
    if start == 0 {
        return Cow::Borrowed(text);
    }
    spoken.push_str(&text[start..]);
    Cow::Owned(spoken)
}

pub(super) fn parts(text: &str, dual: bool) -> Vec<Part<'_>> {
    if !dual {
        return vec![Part {
            english: false,
            text,
        }];
    }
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
    fn chinese_labels_stay_with_the_main_voice() {
        let spoken = chinese_labels("情况A，按 b 键。Ａ股与方案(C)，类别（Ｄ）。");
        assert_eq!(spoken, "情况诶，按 比 键。诶股与方案(西)，类别（迪）。");
        assert_eq!(
            parts(&spoken, true),
            [Part {
                english: false,
                text: &spoken
            }]
        );
        for original in [
            "按 Ctrl+C，打开 a.txt，运行 f()。查看 AI、A/B、B2 和 C++。",
            "这是 Plan A 和 I am a student 的例子。请按 Esc。",
            "A single letter is a label.",
        ] {
            assert_eq!(chinese_labels(original), original);
        }
    }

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
