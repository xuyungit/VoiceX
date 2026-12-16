//! Local-only target list shared by the two desktop hosts.
use super::{StorageError, get_user_config_value_in, set_user_config_value_in};
use chrono::DateTime;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RecentTargetApp {
    pub platform: String,
    pub app_name: String,
    pub match_kind: String,
    pub match_value: String,
    pub display_name: Option<String>,
    pub process_name: Option<String>,
    pub bundle_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_user_model_id: Option<String>,
    pub executable_path: Option<String>,
    pub last_seen_at: String,
}

const RECENT_TARGET_APPS_KEY: &str = "recent_target_apps";
const MAX_RECENT_TARGET_APPS: usize = 5;

pub fn get_recent_target_apps_in(conn: &Connection) -> Result<Vec<RecentTargetApp>, StorageError> {
    let Some(json) = get_user_config_value_in(conn, RECENT_TARGET_APPS_KEY)? else {
        return Ok(Vec::new());
    };

    match serde_json::from_str::<Vec<RecentTargetApp>>(&json) {
        Ok(apps) => Ok(apps),
        Err(err) => {
            log::warn!(
                "Failed to parse recent target apps, returning empty list: {}",
                err
            );
            Ok(Vec::new())
        }
    }
}

pub fn remember_recent_target_app_in(
    conn: &Connection,
    app: &RecentTargetApp,
) -> Result<(), StorageError> {
    let mut apps = get_recent_target_apps_in(conn)?;
    let same_app = |existing: &RecentTargetApp| {
        existing.platform.eq_ignore_ascii_case(&app.platform)
            && existing.match_kind == app.match_kind
            && existing.match_value == app.match_value
    };
    let seen_at = |entry: &RecentTargetApp| DateTime::parse_from_rfc3339(&entry.last_seen_at).ok();
    let captured_at = seen_at(app);
    // Blocking workers may finish in a different order from the hotkey presses.
    if apps
        .iter()
        .any(|existing| same_app(existing) && seen_at(existing) > captured_at)
    {
        return Ok(());
    }
    apps.retain(|existing| !same_app(existing));
    apps.insert(0, app.clone());
    apps.sort_by_cached_key(|entry| Reverse(seen_at(entry)));
    apps.truncate(MAX_RECENT_TARGET_APPS);

    let payload = serde_json::to_string(&apps)
        .map_err(|err| StorageError::SerializeFailed(err.to_string()))?;
    set_user_config_value_in(conn, RECENT_TARGET_APPS_KEY, &payload)
}
