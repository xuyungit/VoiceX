//! Bounded, local language hints. Never change the text sent to speech.
fn clean(input: &str) -> String {
    let s: String = input.chars().take(512).collect();
    let mut result = String::with_capacity(s.len());
    for token in s.split_whitespace() {
        if token.starts_with("--")
            || token.contains("://")
            || token.contains('/') && token.len() > 15
            || token.contains('@')
            || token.contains('_') && token.len() > 12
        {
            continue;
        }
        for c in token.chars() {
            result.push(if c.is_alphabetic() { c } else { ' ' });
        }
        result.push(' ');
    }
    result
}
fn route(input: &str) -> &'static str {
    let s = clean(input);
    let (mut han, mut kana, mut hang, mut latin, mut cyr, mut other) = (0, 0, 0, 0, 0, 0);
    for c in s.chars() {
        match c as u32 {
            0x3400..=0x9fff | 0x20000..=0x323af => han += 1,
            0x3041..=0x30ff | 0xff66..=0xff9f => kana += 1,
            0xac00..=0xd7af => hang += 1,
            0x400..=0x52f => cyr += 1,
            0x41..=0x24f => latin += 1,
            _ if c.is_alphabetic() => other += 1,
            _ => {}
        }
    }
    let total = latin + han + kana + hang + cyr + other;
    if total == 0 {
        return "und";
    }
    if kana >= 2 && (han + kana) * 4 >= total {
        return "jpn";
    }
    if hang >= 3 && hang * 4 >= total {
        return "kor";
    }
    if ((han >= 10 && input.chars().take(512).any(|c| "。！？".contains(c)))
        || (han >= 6
            && s.chars().any(|c| {
                "的了在这個们和我请将与从是为能還把也到不被會這們請將與從為你".contains(c)
            })))
        && han * 5 >= total
        && kana == 0
        && hang == 0
    {
        return "cmn";
    }
    if (cyr >= 8 && cyr * 2 > total) || (other >= 8 && other * 2 > total) {
        return whatlang::detect(&s)
            .filter(|i| {
                i.is_reliable()
                    || i.lang().code() == whichlang::detect_language(&s).three_letter_code()
            })
            .map_or("und", |i| i.lang().code());
    }
    if latin < 14 || latin * 4 < total * 3 || s.split_whitespace().count() < 3 {
        return "und";
    }
    // For Latin text, keep the current voice on syntax-heavy inputs.
    if input
        .chars()
        .take(512)
        .filter(|c| "{}[]()+=<>;|".contains(*c))
        .take(2)
        .count()
        == 2
    {
        return "und";
    }
    // Multiple uppercase labels/keywords with little surrounding prose.
    let mut words = 0;
    let mut capitals = 0;
    for word in s.split_whitespace() {
        words += 1;
        if word.len() >= 2 && word.bytes().all(|b| b.is_ascii_uppercase()) {
            capitals += 1;
        }
    }
    if capitals >= 2 && capitals * 3 >= words {
        return "und";
    }
    if let Some(i) = whatlang::detect(&s) {
        // whichlang has no Danish or Finnish model. Only accept a confident
        // whatlang result for these languages, keeping the two-model check elsewhere.
        if (matches!(i.lang(), whatlang::Lang::Dan | whatlang::Lang::Fin) && i.is_reliable())
            || i.lang().code() == whichlang::detect_language(&s).three_letter_code()
        {
            return i.lang().code();
        }
    }
    "und"
}

pub(super) fn detect(text: &str) -> Option<&'static str> {
    Some(match route(text) {
        "eng" => "en",
        "cmn" => "zh",
        "jpn" => "ja",
        "kor" => "ko",
        "rus" => "ru",
        "ukr" => "uk",
        "ell" => "el",
        "ara" => "ar",
        "hin" => "hi",
        "tha" => "th",
        "deu" => "de",
        "fra" => "fr",
        "spa" => "es",
        "por" => "pt",
        "ita" => "it",
        "nld" => "nl",
        "vie" => "vi",
        "swe" => "sv",
        "tur" => "tr",
        "fin" => "fi",
        "dan" => "da",
        _ => return None,
    })
}
#[test]
fn route_only_confident_prose() {
    for (text, expected) in [
        (
            "我们在 macOS 上用 Rust 和 GPUI 实现了新的设置界面。",
            Some("zh"),
        ),
        (
            "The report explains how our new speech engine works.",
            Some("en"),
        ),
        (
            concat!(
                "Rapporten beskriver, hvordan vores nye oplæsningsfunktion automatisk vælger en stemme, der passer til sproget i teksten. ",
                "Det er en stor fordel for brugere, der arbejder med flere forskellige sprog i hverdagen. ",
                "Hver bruger kan selv ændre indstillingerne og vælge, hvilken stemme der skal læse de forskellige tekster højt. ",
                "Valget bliver gemt for hver enkelt model, så du ikke behøver at vælge igen næste gang. ",
            ),
            Some("da"),
        ),
        (
            "Kokous alkaa huomenna kello kolme. Muistathan ottaa uusimman raportin mukaan.",
            Some("fi"),
        ),
        ("駅で会いましょう。", Some("ja")),
        (
            "صباح الخير، سيبدأ الاجتماع غدًا في الساعة الثالثة بعد الظهر.",
            Some("ar"),
        ),
        ("สวัสดีครับ พรุ่งนี้มีประชุมตอนบ่ายสามโมง", Some("th")),
        ("東京大学医学部附属病院", None),
        ("Ctrl+Shift+Space", None),
        ("SELECT name FROM voices WHERE active = 1", None),
    ] {
        assert_eq!(detect(text), expected, "{text}");
    }
}
