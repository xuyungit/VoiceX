//! Shared DashScope regional hosts and transcription options.
use super::AsrError;
use serde_json::{json, Value};

pub(super) fn qwen_endpoint(raw_url: &str) -> Result<reqwest::Url, AsrError> {
    let url = reqwest::Url::parse(raw_url.trim())
        .map_err(|e| AsrError::ConnectionFailed(format!("Invalid Qwen endpoint: {e}")))?;
    if !matches!(url.scheme(), "ws" | "wss" | "http" | "https") {
        return Err(AsrError::ConnectionFailed(
            "Unsupported Qwen endpoint scheme".into(),
        ));
    }
    Ok(url)
}

// Match URL.hostname for region selection and URL.host for requests. In
// particular, an explicit port must not override an embedded workspace.
pub(super) fn qwen_host(url: &reqwest::Url, workspace: Option<&str>) -> Result<String, AsrError> {
    let host = url
        .host_str()
        .ok_or_else(|| AsrError::ConnectionFailed("Missing Qwen endpoint host".into()))?;
    let Some(workspace_id) = workspace.filter(|_| !host.ends_with(".maas.aliyuncs.com")) else {
        return Ok(match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_string(),
        });
    };
    let workspace_id = workspace_id.trim();
    if workspace_id.is_empty() {
        return Err(AsrError::ConnectionFailed(
            "Qwen-Audio ASR requires an Alibaba Cloud Workspace ID or a full workspace-scoped endpoint".to_string(),
        ));
    }
    if !workspace_id
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
    {
        return Err(AsrError::ConnectionFailed(
            "Alibaba Cloud Workspace ID contains invalid characters".to_string(),
        ));
    }

    let region_host = if host == "dashscope-intl.aliyuncs.com" || host.contains("ap-southeast-1") {
        "ap-southeast-1.maas.aliyuncs.com"
    } else {
        "cn-beijing.maas.aliyuncs.com"
    };
    Ok(format!("{}.{}", workspace_id, region_host))
}

pub(crate) fn language_hints(raw: &str, supports_multiple: bool) -> Vec<String> {
    let limit = if supports_multiple { 4 } else { 1 };
    raw.split([',', ' ', '\n', '\t'])
        .map(str::trim)
        .filter(|part| !part.is_empty() && *part != "auto")
        .take(limit)
        .map(str::to_string)
        .collect()
}

pub(crate) fn build_instant_vocabulary(
    hotwords: &[String],
    configured_weight: u32,
) -> serde_json::Map<String, Value> {
    let weight = match configured_weight {
        1..=5 | 50 => configured_weight,
        _ => 4,
    };
    let max_words = if weight == 50 { 50 } else { 2000 };
    let mut vocabulary = serde_json::Map::new();
    let mut skipped = 0usize;

    for word in hotwords {
        let word = word.trim();
        if word.is_empty() || vocabulary.contains_key(word) {
            continue;
        }
        if vocabulary.len() >= max_words {
            skipped += 1;
            continue;
        }
        let valid = if word.is_ascii() {
            word.split_whitespace().count() <= 7
        } else {
            word.chars().count() <= 15
        };
        if !valid {
            skipped += 1;
            continue;
        }
        vocabulary.insert(word.to_string(), json!(weight));
    }

    if skipped > 0 {
        log::warn!(
            "Qwen-Audio ASR: skipped {} dictionary entries that exceed hotword limits",
            skipped
        );
    }
    vocabulary
}
