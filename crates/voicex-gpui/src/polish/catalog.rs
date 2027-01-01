//! Model lists are stored locally in user_config.
//! The database worker serializes updates, never the network requests.
use super::{BUILTINS, LLMConfig, address, llm};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use voicex_core::storage::{Database, get_user_config_value_in, set_user_config_value_in};

const KEY: &str = "llm_model_cache";
const HOUR: i64 = 3_600_000;
const LIMIT: usize = 32;

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
struct Entry {
    models: Option<Vec<String>>,
    fetched_at: Option<i64>,
    last_failed_at: Option<i64>,
    updated_at: i64,
}
impl Entry {
    fn due(&self, now: i64) -> bool {
        self.fetched_at
            .is_none_or(|t| now.saturating_sub(t) >= 24 * HOUR)
            && self
                .last_failed_at
                .is_none_or(|t| now.saturating_sub(t) >= HOUR)
    }
}
type Entries = BTreeMap<String, Entry>;

pub struct Snapshot {
    pub models: Vec<String>,
    pub refresh: bool,
    pub failed: bool,
}

// Match JavaScript charCodeAt and Math.imul, including non-BMP credentials.
#[cfg(all(test, feature = "polish-integration"))]
fn key(provider: &str, c: &LLMConfig) -> String {
    scoped_key(provider, c, None)
}

pub(crate) fn scoped_key(provider: &str, c: &LLMConfig, account: Option<&(String, u64)>) -> String {
    let scope = match provider {
        "custom" if c.is_gemini_protocol() => "custom-gemini",
        "custom" => "custom-openai",
        named => named,
    };
    let revision = account
        .map(|(id, rev)| format!("\0{id}\0{rev}"))
        .unwrap_or_default();
    let mut fnv = 0x811c9dc5u32;
    let mut djb = 5381u32;
    for unit in address(&c.base_url)
        .encode_utf16()
        .chain([0])
        .chain(c.api_key.trim().encode_utf16())
        .chain(revision.encode_utf16())
    {
        fnv = (fnv ^ u32::from(unit)).wrapping_mul(0x01000193);
        djb = djb.wrapping_mul(33) ^ u32::from(unit);
    }
    format!("{scope}|{fnv:08x}{djb:08x}")
}
fn valid(key: &str) -> bool {
    key.split_once('|').is_some_and(|(scope, hash)| {
        (matches!(scope, "custom-openai" | "custom-gemini")
            || BUILTINS.iter().any(|(p, _)| *p == scope))
            && hash.len() == 16
            && hash.bytes().all(|c| matches!(c,b'0'..=b'9'|b'a'..=b'f'))
    })
}

pub(crate) fn official(provider: &str, base: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(base) else {
        return false;
    };
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let host = url.host_str().unwrap_or_default();
    let path = url.path().trim_end_matches('/');
    match provider {
        "gemini" => llm::is_official_gemini_base_url(base),
        "openai" => llm::is_official_openai_base_url(base),
        "qwen" => llm::catalog::qwen_catalog_url(&url).is_some(),
        "volcengine" => {
            path == "/api/v3"
                && url.port().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
                && host
                    .strip_prefix("ark.")
                    .and_then(|h| h.strip_suffix(".volces.com"))
                    .is_some_and(|r| {
                        !r.is_empty() && r.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    })
        }
        "deepseek" => host == "api.deepseek.com",
        "anthropic" => host == "api.anthropic.com",
        _ => false,
    }
}

fn save(db: &Database, entries: &mut Entries) -> anyhow::Result<()> {
    while entries.len() > LIMIT {
        let oldest = entries
            .iter()
            .min_by_key(|(_, e)| e.updated_at)
            .unwrap()
            .0
            .clone();
        entries.remove(&oldest);
    }
    set_user_config_value_in(db.connection(), KEY, &serde_json::to_string(entries)?)?;
    Ok(())
}
fn read(db: &Database) -> anyhow::Result<Entries> {
    let Some(raw) = get_user_config_value_in(db.connection(), KEY)? else {
        return Ok(Entries::new());
    };
    let mut entries = Entries::new();
    let mut rewrite = false;
    if let Ok(serde_json::Value::Object(values)) = serde_json::from_str(&raw) {
        for (id, value) in values {
            if !valid(&id) || !value.is_object() {
                rewrite = true;
                continue;
            }
            rewrite |= value.get("lastError").is_some();
            if let Ok(entry) = serde_json::from_value(value) {
                entries.insert(id, entry);
            } else {
                rewrite = true;
            }
        }
    } else {
        rewrite = true;
    }
    if rewrite || entries.len() > LIMIT {
        save(db, &mut entries)?;
    }
    Ok(entries)
}

// Read once per history dialog, regardless of the number of connections.
pub(crate) fn cached_models(db: &Database) -> Result<BTreeMap<String, Vec<String>>, String> {
    read(db)
        .map(|entries| {
            entries
                .into_iter()
                .filter_map(|(k, e)| Some((k, e.models?)))
                .collect()
        })
        .map_err(|_| crate::i18n::tr("无法读取模型缓存，请手动刷新。").to_owned())
}

#[cfg(all(test, feature = "polish-integration"))]
fn restore(db: &Database, provider: &str, config: &LLMConfig) -> anyhow::Result<Snapshot> {
    restore_for(db, provider, config, None)
}
pub(super) fn restore_for(
    db: &Database,
    provider: &str,
    config: &LLMConfig,
    account: Option<&(String, u64)>,
) -> anyhow::Result<Snapshot> {
    let entry = read(db)?
        .remove(&scoped_key(provider, config, account))
        .unwrap_or_default();
    Ok(Snapshot {
        refresh: config.is_valid()
            && official(provider, &config.base_url)
            && entry.due(chrono::Utc::now().timestamp_millis()),
        failed: entry.last_failed_at.is_some(),
        models: entry.models.unwrap_or_default(),
    })
}

pub struct Update {
    pub account: Option<(String, u64)>,
    pub key: String,
    pub models: Option<Vec<String>>,
}
impl Update {
    pub fn store(self, db: &Database) -> anyhow::Result<()> {
        if let Some((id, revision)) = self.account
            && db
                .get_settings()?
                .services
                .get(&id)
                .is_none_or(|a| a.revision != revision)
        {
            return Ok(());
        }
        let mut all = read(db)?;
        let entry = all.entry(self.key).or_default();
        let now = chrono::Utc::now().timestamp_millis();
        entry.updated_at = now;
        if let Some(models) = self.models {
            entry.models = Some(models);
            entry.fetched_at = Some(now);
            entry.last_failed_at = None;
        } else {
            entry.last_failed_at = Some(now);
        }
        save(db, &mut all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_official_endpoints_refresh_after_expiry_and_cooldown() {
        for (provider, base) in [
            ("openai", "https://api.openai.com/v1"),
            (
                "qwen",
                "https://sample.cn-beijing.maas.aliyuncs.com/compatible-mode/v1/",
            ),
            (
                "qwen",
                "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
            ),
            ("volcengine", "https://ark.cn-beijing.volces.com/api/v3"),
            ("gemini", llm::default_gemini_base_url()),
            ("deepseek", "https://api.deepseek.com"),
            ("anthropic", "https://api.anthropic.com"),
        ] {
            assert!(official(provider, base), "{provider}");
            assert!(!official("custom", base));
            assert!(!official(provider, "https://gateway.invalid/v1"));
        }
        assert!(!official(
            "qwen",
            "https://maas.aliyuncs.com.invalid/compatible-mode/v1"
        ));
        assert!(!official("deepseek", "http://api.deepseek.com"));
        let mut entry = Entry {
            fetched_at: Some(0),
            ..Default::default()
        };
        assert!(!entry.due(24 * HOUR - 1));
        assert!(entry.due(24 * HOUR));
        entry.last_failed_at = Some(24 * HOUR);
        assert!(!entry.due(25 * HOUR - 1));
        assert!(entry.due(25 * HOUR));
    }
    #[cfg(feature = "polish-integration")]
    #[test]
    fn previous_host_cache_is_scoped_and_survives_reopen_and_failed_refresh() {
        let root = tempfile::tempdir().unwrap();
        let db = Database::open(root.path()).unwrap();
        let mut c = llm::build_llm_config_from_settings(&Default::default());
        c.provider_type = llm::LLMProviderType::Custom;
        c.base_url = " https://example.invalid/v1/// ".into();
        c.api_key = " 测试🔑 ".into();
        let id = "custom-openai|4f7d0ffbc2497d59";
        assert_eq!(key("custom", &c), id);
        let json = r#"{"https://old.invalid/":{"models":[]},"custom-openai|4f7d0ffbc2497d59":{"models":["manual"],"fetchedAt":10,"updatedAt":10,"lastFailedAt":null,"lastError":"private"}}"#;
        set_user_config_value_in(db.connection(), KEY, json).unwrap();
        let prev = restore(&db, "custom", &c).unwrap();
        assert_eq!(prev.models, ["manual"]);
        assert!(!prev.refresh);
        Update {
            account: None,
            key: id.into(),
            models: None,
        }
        .store(&db)
        .unwrap();
        db.close().unwrap();
        let db = Database::open(root.path()).unwrap();
        let failed = restore(&db, "custom", &c).unwrap();
        assert!(failed.failed && !failed.refresh);
        assert_eq!(failed.models, ["manual"]);
        Update {
            account: None,
            key: id.into(),
            models: Some(vec!["updated".into()]),
        }
        .store(&db)
        .unwrap();
        let value = get_user_config_value_in(db.connection(), KEY)
            .unwrap()
            .unwrap();
        assert!(
            !value.contains("invalid") && !value.contains("private") && !value.contains("测试")
        );
        let stored: serde_json::Value = serde_json::from_str(&value).unwrap();
        assert_eq!(stored[id]["models"][0], "updated");
        assert!(stored[id]["lastFailedAt"].is_null() && stored[id]["fetchedAt"].is_number());
        c.api_mode = llm::LLMApiMode::Gemini;
        assert!(restore(&db, "custom", &c).unwrap().models.is_empty());
        c.api_mode = llm::LLMApiMode::ChatCompletions;
        c.api_key = "other".into();
        assert!(restore(&db, "custom", &c).unwrap().models.is_empty());
    }
}
