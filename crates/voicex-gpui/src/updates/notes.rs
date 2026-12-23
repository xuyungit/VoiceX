//! Split the published Markdown once, independently of the current UI language.
use gpui_kit::SharedString;

mod sections;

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
        if let Some((zh, en)) = sections::bilingual(&source) {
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
