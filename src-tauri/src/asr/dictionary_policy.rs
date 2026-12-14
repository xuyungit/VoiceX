#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct DictionaryPolicy {
    default_enabled: bool,
    channel: String,
}

static DICTIONARY_POLICIES: std::sync::LazyLock<
    std::collections::BTreeMap<String, DictionaryPolicy>,
> = std::sync::LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../src/shared/asrDictionary.json"))
        .expect("valid shared ASR dictionary policies")
});

pub(super) fn default_dictionary_enabled(provider: &str) -> bool {
    DICTIONARY_POLICIES
        .get(provider)
        .is_some_and(|policy| policy.channel != "unsupported" && policy.default_enabled)
}
pub(super) fn dictionary_words(text: &str, enabled: bool) -> Vec<String> {
    if !enabled {
        return Vec::new();
    }
    let mut seen = std::collections::HashSet::new();
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && seen.insert(*line))
        .map(str::to_owned)
        .collect()
}
