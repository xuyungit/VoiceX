//! Split the published Markdown once, independently of the current UI language.
use gpui_kit::SharedString;

#[derive(Default)]
pub struct Notes {
    zh: SharedString,
    en: SharedString,
}

impl Notes {
    pub fn localized(&self, english: bool) -> &SharedString {
        if english { &self.en } else { &self.zh }
    }
}

impl From<&str> for Notes {
    fn from(raw: &str) -> Self {
        let source = raw.trim().replace("\r\n", "\n");
        if let Some((zh, en)) = bilingual(&source) {
            Self {
                zh: zh.into(),
                en: en.into(),
            }
        } else {
            let text = SharedString::from(source);
            Self {
                zh: text.clone(),
                en: text,
            }
        }
    }
}

fn has_chinese(s: &str) -> bool {
    s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
}

enum Section {
    Intro,
    Chinese,
    Packages,
    English,
}

fn heading(line: &str) -> Option<Section> {
    let title = line.strip_prefix("##")?;
    if !title.starts_with(char::is_whitespace) {
        return None;
    }
    let title = title.trim_end_matches('#').to_ascii_lowercase();
    match title.split_whitespace().collect::<Vec<_>>().as_slice() {
        ["中文" | "简体中文" | "中文说明" | "本版更新"] => Some(Section::Chinese),
        ["安装包"] => Some(Section::Packages),
        ["english"] | ["what's" | "whats", "new"] => Some(Section::English),
        _ => None,
    }
}

fn rule(line: &str) -> bool {
    line.len() >= 3 && line.bytes().all(|b| matches!(b, b'-' | b'*' | b'_'))
}

fn bilingual(source: &str) -> Option<(String, String)> {
    let lines: Vec<_> = source.lines().collect();
    let mut sections = Vec::new();
    let mut rules = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    for (i, line) in lines.iter().enumerate() {
        let line = line.trim();
        if let Some((marker, width)) = fence {
            if line.len() >= width && line.trim_matches(marker).is_empty() {
                fence = None;
            }
        } else if line.starts_with("```") || line.starts_with("~~~") {
            let marker = line.as_bytes()[0] as char;
            fence = Some((marker, line.len() - line.trim_start_matches(marker).len()));
        } else if let Some(section) = heading(line) {
            sections.push((i, section));
        } else if rule(line) {
            rules.push(i);
        }
    }

    // v0.19.2 used a horizontal rule instead of language headings.
    if sections.is_empty() {
        let [i] = rules.as_slice() else { return None };
        let mut zh = lines[..*i].join("\n");
        let mut en = lines[i + 1..].join("\n");
        if !has_chinese(&zh) {
            std::mem::swap(&mut zh, &mut en);
        }
        return (has_chinese(&zh)
            && !has_chinese(&en)
            && en.bytes().any(|b| b.is_ascii_alphabetic()))
        .then(|| (zh.trim().to_owned(), en.trim().to_owned()));
    }

    if !sections
        .iter()
        .any(|(_, s)| matches!(s, Section::Chinese | Section::Packages))
        || !sections.iter().any(|(_, s)| matches!(s, Section::English))
    {
        return None;
    }
    let mut zh = Vec::new();
    let mut en = Vec::new();
    let mut start = 0;
    let mut current = Section::Intro;
    for (end, next) in sections.into_iter().chain([(lines.len(), Section::Intro)]) {
        let body = &lines[start..end];
        let content = |line: &&str| !line.trim().is_empty() && !rule(line.trim());
        if let Some(first) = body.iter().position(content) {
            let last = body.iter().rposition(content).unwrap();
            let text = body[first..=last].join("\n");
            match current {
                Section::Intro if has_chinese(&text) => zh.push(text),
                Section::Intro => (),
                Section::Chinese => zh.push(text),
                Section::Packages => zh.push(format!("### 安装包\n\n{text}")),
                Section::English => en.push(text),
            }
        }
        start = end + 1;
        current = next;
    }
    (!zh.is_empty() && !en.is_empty()).then(|| (zh.join("\n\n"), en.join("\n\n")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_markdown_and_ignores_language_markers_in_code() {
        let raw = "## 简体中文\r\n**改进**\r\n```md\n## English\n---\n```\n## English\n- `Fix`";
        let notes = Notes::from(raw);
        assert_eq!(
            notes.localized(false).as_str(),
            "**改进**\n```md\n## English\n---\n```"
        );
        assert_eq!(notes.localized(true).as_str(), "- `Fix`");
    }

    #[test]
    fn legacy_notes_keep_the_intro_and_packages_only_in_chinese() {
        let raw = "简介\n## 本版更新\n- 新增\n## 安装包\nDMG\n---\n## What's new\n- Added";
        let notes = Notes::from(raw);
        assert_eq!(
            notes.localized(false).as_str(),
            "简介\n\n- 新增\n\n### 安装包\n\nDMG"
        );
        assert_eq!(notes.localized(true).as_str(), "- Added");
        let split = Notes::from("English\n---\n中文");
        assert_eq!(split.localized(false).as_str(), "中文");
        assert_eq!(split.localized(true).as_str(), "English");
        let single = "First\n---\nSecond";
        assert_eq!(Notes::from(single).localized(false).as_str(), single);
    }
}
