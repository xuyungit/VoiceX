//! Markdown section parsing shared by About and the release command.
pub(super) fn has_chinese(s: &str) -> bool {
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

pub(super) fn bilingual(source: &str) -> Option<(String, String)> {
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
