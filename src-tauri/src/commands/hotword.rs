use super::settings::AppSettings;
use crate::services::hotword_service::{BoostingTable, HotwordService};
use crate::storage;
use serde::{Deserialize, Serialize};
use tauri::Manager;

#[derive(Debug, Serialize, Deserialize)]
pub struct SyncResult {
    pub status: String, // "synced", "downloaded", "uploaded", "created", "skipped", "error"
    pub message: String,
    pub remote_updated_at: String,
    pub local_updated_at: String,
    pub diagnostics: Option<SyncDiagnostics>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct SyncDiagnostics {
    pub server_updated_at: String,
    pub remote_synced_at: String,
    pub local_updated_at: String,
    pub local_word_count: usize,
    pub remote_word_count: usize,
    pub server_newer: bool,
    pub local_newer: bool,
    pub count_mismatch: bool,
    pub has_file_content: bool,
    pub file_size: usize,
    pub linked_table_id: String,
    pub table_name: String,
}

impl SyncDiagnostics {
    fn new(settings: &AppSettings, table: &BoostingTable, local_count: usize) -> Self {
        Self {
            server_updated_at: table.update_time.clone(),
            remote_synced_at: settings.remote_hotword_updated_at.clone(),
            local_updated_at: settings.local_hotword_updated_at.clone(),
            local_word_count: local_count,
            remote_word_count: table.word_count as usize,
            server_newer: false,
            local_newer: false,
            count_mismatch: local_count != table.word_count as usize,
            has_file_content: false,
            file_size: 0,
            linked_table_id: table.id.clone(),
            table_name: table.name.clone(),
        }
    }
}

fn newer_than_sync(
    time: chrono::DateTime<chrono::Utc>,
    last_sync: chrono::DateTime<chrono::Utc>,
) -> bool {
    time.signed_duration_since(last_sync) > chrono::Duration::seconds(1)
}

fn find_remote_table(
    tables: &[BoostingTable],
    settings: &AppSettings,
) -> Result<Option<BoostingTable>, String> {
    let found = tables
        .iter()
        .find(|t| !settings.online_hotword_id.is_empty() && t.id == settings.online_hotword_id)
        .or_else(|| {
            tables
                .iter()
                .find(|t| t.name.eq_ignore_ascii_case("voicex_hotwords"))
        });
    if found.is_some_and(|t| t.app_id != settings.volc_app_id) {
        return Err("Remote hotword table belongs to a different app.".into());
    }
    Ok(found.cloned())
}

// Force authorizes replacing the local words, never a different account or link.
fn request_is_current(start: &AppSettings, latest: &AppSettings, force: bool) -> bool {
    start.volc_app_id == latest.volc_app_id
        && start.volc_access_key == latest.volc_access_key
        && start.volc_secret_key == latest.volc_secret_key
        && start.online_hotword_id == latest.online_hotword_id
        && start.remote_hotword_updated_at == latest.remote_hotword_updated_at
        && (force
            || (start.local_hotword_updated_at == latest.local_hotword_updated_at
                && start.dictionary_text == latest.dictionary_text))
}

enum Change {
    Link,
    Upload(String),
    Download(String),
    ForceDownload(String),
}

impl Change {
    fn apply(self, start: &AppSettings, latest: &mut AppSettings, table: &BoostingTable) -> bool {
        if !request_is_current(start, latest, matches!(self, Self::ForceDownload(_))) {
            return false;
        }
        latest.online_hotword_id.clone_from(&table.id);
        latest
            .remote_hotword_updated_at
            .clone_from(&table.update_time);
        match self {
            Self::Link => {}
            Self::Upload(text) | Self::Download(text) | Self::ForceDownload(text) => {
                latest.dictionary_text = text;
            }
        }
        true
    }
}

fn result_for(
    latest: &AppSettings,
    mut diagnostics: Option<SyncDiagnostics>,
    status: &str,
    message: &str,
) -> SyncResult {
    if let Some(d) = &mut diagnostics {
        d.local_updated_at
            .clone_from(&latest.local_hotword_updated_at);
        d.remote_synced_at
            .clone_from(&latest.remote_hotword_updated_at);
        d.local_word_count = HotwordService::get_normalized_content(&latest.dictionary_text)
            .lines()
            .count();
        d.count_mismatch = d.local_word_count != d.remote_word_count;
    }
    SyncResult {
        status: status.to_owned(),
        message: message.to_owned(),
        remote_updated_at: latest.remote_hotword_updated_at.clone(),
        local_updated_at: latest.local_hotword_updated_at.clone(),
        diagnostics,
    }
}

fn skipped(latest: &AppSettings, diagnostics: Option<SyncDiagnostics>) -> SyncResult {
    result_for(
        latest,
        diagnostics,
        "skipped",
        "Hotword settings changed during sync. Local changes kept. Please sync again.",
    )
}

fn commit(
    app: &tauri::AppHandle,
    start: &AppSettings,
    table: &BoostingTable,
    change: Change,
    mut diagnostics: SyncDiagnostics,
    message: &str,
) -> Result<SyncResult, String> {
    let status = match &change {
        Change::Link => "created",
        Change::Upload(_) => "uploaded",
        Change::Download(text) | Change::ForceDownload(text) => {
            diagnostics.has_file_content = true;
            diagnostics.file_size = text.len();
            "downloaded"
        }
    };
    if table.id != diagnostics.linked_table_id || table.app_id != start.volc_app_id {
        return Err("Hotword response belongs to a different table or app.".into());
    }
    diagnostics.server_updated_at.clone_from(&table.update_time);
    diagnostics.remote_word_count = table.word_count as usize;
    let (latest, applied) =
        storage::update_settings_if(|latest| change.apply(start, latest, table))
            .map_err(|e| e.to_string())?;
    if !applied {
        return Ok(skipped(&latest, Some(diagnostics)));
    }
    app.state::<crate::sync_v2::engine::SyncV2Service>()
        .notify_local_change();
    super::settings::knowledge_changed(app);
    Ok(result_for(&latest, Some(diagnostics), status, message))
}

fn check_detail(listed: &BoostingTable, detail: &BoostingTable) -> Result<(), String> {
    if detail.id != listed.id
        || detail.app_id != listed.app_id
        || detail.update_time != listed.update_time
    {
        return Err("Remote hotword table changed during download. Please sync again.".into());
    }
    Ok(())
}

#[tauri::command]
pub async fn sync_hotwords(app: tauri::AppHandle) -> Result<SyncResult, String> {
    let settings = storage::get_settings().map_err(|e| e.to_string())?;

    if settings.volc_access_key.is_empty()
        || settings.volc_secret_key.is_empty()
        || settings.volc_app_id.is_empty()
    {
        return Err("Please configure Volcengine AK, SK, and App ID first.".to_string());
    }

    let service = HotwordService::new();
    let current_normalized = HotwordService::get_normalized_content(&settings.dictionary_text);
    let local_count = current_normalized.lines().count();
    log::info!(
        "Current local dictionary (normalized): {} unique words",
        local_count
    );

    let tables = service.fetch_remote_tables(&settings).await?;

    // Find our table: check ID first, then fallback to Name if ID is not found or empty
    log::info!(
        "Searching for remote table. Current linked ID: '{}'",
        settings.online_hotword_id
    );
    let remote_table = find_remote_table(&tables, &settings)?;

    if let Some(ref t) = remote_table {
        log::info!("Found match: name='{}', id='{}'", t.name, t.id);
    } else {
        log::info!("No matching table found among {} tables.", tables.len());
        for t in tables.iter().take(5) {
            // Log first few for debugging
            log::info!("  - [Candidate] name='{}', id='{}'", t.name, t.id);
        }
    }

    if remote_table.is_none() {
        // Create new table
        log::info!("No remote hotword table found, creating 'voicex_hotwords'");
        let latest = storage::get_settings_cached().map_err(|e| e.to_string())?;
        if !request_is_current(&settings, &latest, false) {
            return Ok(skipped(&latest, None));
        }
        let create_result = service
            .create_table(&settings, "voicex_hotwords", &settings.dictionary_text)
            .await;

        let new_table = match create_result {
            Ok(t) => t,
            Err(e) if e.contains("BoostingNameDuplicated") => {
                log::warn!("Table 'voicex_hotwords' already exists remotely but wasn't found in search. Attempting to relink...");
                // Re-fetch with a potentially larger list or just search for it
                let tables = service.fetch_remote_tables(&settings).await?;
                if let Some(t) = tables.iter().find(|t| t.name == "voicex_hotwords") {
                    t.clone()
                } else {
                    return Err(format!(
                        "Table name duplicated on server, but still cannot find it locally: {}",
                        e
                    ));
                }
            }
            Err(e) => return Err(e),
        };

        let diagnostics = SyncDiagnostics::new(&settings, &new_table, local_count);
        return commit(
            &app,
            &settings,
            &new_table,
            Change::Link,
            diagnostics,
            "Successfully linked to remote hotword table.",
        );
    }

    let remote = remote_table.unwrap();
    let fallback_ts = chrono::DateTime::from_timestamp(0, 0)
        .unwrap()
        .with_timezone(&chrono::Utc);

    let remote_synced_ts =
        chrono::DateTime::parse_from_rfc3339(&settings.remote_hotword_updated_at)
            .map(|dt| dt.with_timezone(&chrono::Utc))
            .unwrap_or(fallback_ts);

    let local_ts = chrono::DateTime::parse_from_rfc3339(&settings.local_hotword_updated_at)
        .map(|dt| dt.with_timezone(&chrono::Utc))
        .unwrap_or(fallback_ts);

    let server_ts = chrono::DateTime::parse_from_rfc3339(&remote.update_time)
        .map(|dt| dt.with_timezone(&chrono::Utc))
        .unwrap_or(remote_synced_ts);

    // Compare counts for diagnostics and decision logs
    let remote_count = remote.word_count as usize;
    let count_mismatch = local_count != remote_count;

    log::info!("Hotwords sync check: server={}, remote_synced={}, local={}, local_count={}, remote_count={}", 
        server_ts, remote_synced_ts, local_ts, local_count, remote_count);

    if count_mismatch {
        log::info!(
            "Hotwords count mismatch detected (local={}, remote={})",
            local_count,
            remote_count
        );
    }

    let server_newer = newer_than_sync(server_ts, remote_synced_ts);
    let local_newer = newer_than_sync(local_ts, remote_synced_ts);
    let base_diagnostics = SyncDiagnostics {
        server_newer,
        local_newer,
        ..SyncDiagnostics::new(&settings, &remote, local_count)
    };

    let latest = storage::get_settings_cached().map_err(|e| e.to_string())?;
    if !request_is_current(&settings, &latest, false) {
        return Ok(skipped(&latest, Some(base_diagnostics)));
    }

    // 1. If both changed since last sync, pick the latest (last-write-wins)
    if server_newer && local_newer {
        if local_ts > server_ts {
            log::info!(
                "Both sides updated. Local is newer ({} > {}), uploading...",
                local_ts,
                server_ts
            );
            let updated = service
                .update_table(&settings, &remote.id, &settings.dictionary_text)
                .await?;
            return commit(
                &app,
                &settings,
                &updated,
                Change::Upload(current_normalized),
                base_diagnostics,
                "Uploaded local hotword changes to server.",
            );
        }

        log::info!(
            "Both sides updated. Server is newer ({} > {}), downloading...",
            server_ts,
            local_ts
        );
        let detail = service.get_table_detail(&settings, &remote.id).await?;
        check_detail(&remote, &detail)?;
        if let Some(content) = detail.file_content {
            return commit(
                &app,
                &settings,
                &remote,
                Change::Download(content),
                base_diagnostics,
                "Downloaded newer hotwords from server.",
            );
        }

        return Ok(SyncResult {
            status: "error".to_string(),
            message: "Server did not return hotword content; local dictionary unchanged."
                .to_string(),
            remote_updated_at: settings.remote_hotword_updated_at.clone(),
            local_updated_at: settings.local_hotword_updated_at.clone(),
            diagnostics: Some(base_diagnostics),
        });
    }

    // 2. Check if server is newer
    if server_newer {
        log::info!(
            "Server hotwords are newer ({} > {}), downloading...",
            server_ts,
            remote_synced_ts
        );
        let detail = service.get_table_detail(&settings, &remote.id).await?;
        check_detail(&remote, &detail)?;
        if let Some(content) = detail.file_content {
            return commit(
                &app,
                &settings,
                &remote,
                Change::Download(content),
                base_diagnostics,
                "Downloaded newer hotwords from server.",
            );
        }

        return Ok(SyncResult {
            status: "error".to_string(),
            message: "Server did not return hotword content; local dictionary unchanged."
                .to_string(),
            remote_updated_at: settings.remote_hotword_updated_at.clone(),
            local_updated_at: settings.local_hotword_updated_at.clone(),
            diagnostics: Some(base_diagnostics),
        });
    }

    // 3. Check if local is newer
    if local_newer {
        log::info!(
            "Local hotwords are newer ({} > {}), uploading...",
            local_ts,
            remote_synced_ts
        );
        let updated = service
            .update_table(&settings, &remote.id, &settings.dictionary_text)
            .await?;
        return commit(
            &app,
            &settings,
            &updated,
            Change::Upload(current_normalized),
            base_diagnostics,
            "Uploaded local hotword changes to server.",
        );
    }

    if count_mismatch {
        log::warn!("Hotwords count mismatch without timestamp changes; attempting reconciliation.");
        if local_ts > server_ts {
            log::info!(
                "Count mismatch and local timestamp newer ({} > {}), uploading...",
                local_ts,
                server_ts
            );
            let updated = service
                .update_table(&settings, &remote.id, &settings.dictionary_text)
                .await?;
            return commit(
                &app,
                &settings,
                &updated,
                Change::Upload(current_normalized),
                base_diagnostics,
                "Uploaded local hotword changes to reconcile mismatch.",
            );
        }

        log::info!("Count mismatch with no newer local timestamp; attempting download.");
        let detail = service.get_table_detail(&settings, &remote.id).await?;
        check_detail(&remote, &detail)?;
        if let Some(content) = detail.file_content {
            return commit(
                &app,
                &settings,
                &remote,
                Change::Download(content),
                base_diagnostics,
                "Downloaded hotwords to reconcile mismatch.",
            );
        }

        return Ok(SyncResult {
            status: "error".to_string(),
            message: "Server did not return hotword content; local dictionary unchanged."
                .to_string(),
            remote_updated_at: settings.remote_hotword_updated_at.clone(),
            local_updated_at: settings.local_hotword_updated_at.clone(),
            diagnostics: Some(base_diagnostics),
        });
    }

    log::debug!("Hotwords already in sync ({} words).", local_count);

    Ok(SyncResult {
        status: "synced".to_string(),
        message: "Hotwords are already in sync.".to_string(),
        remote_updated_at: settings.remote_hotword_updated_at.clone(),
        local_updated_at: settings.local_hotword_updated_at.clone(),
        diagnostics: Some(base_diagnostics),
    })
}

#[tauri::command]
pub async fn force_download_hotwords(app: tauri::AppHandle) -> Result<SyncResult, String> {
    let settings = storage::get_settings().map_err(|e| e.to_string())?;
    if settings.volc_access_key.is_empty()
        || settings.volc_secret_key.is_empty()
        || settings.volc_app_id.is_empty()
    {
        return Err("Please configure Volcengine AK, SK, and App ID first.".to_string());
    }

    let service = HotwordService::new();
    let current_normalized = HotwordService::get_normalized_content(&settings.dictionary_text);
    let local_count = current_normalized.lines().count();

    let tables = service.fetch_remote_tables(&settings).await?;
    let remote = find_remote_table(&tables, &settings)?
        .ok_or_else(|| "No remote hotword table found to download.".to_string())?;

    let diagnostics = SyncDiagnostics::new(&settings, &remote, local_count);
    let latest = storage::get_settings_cached().map_err(|e| e.to_string())?;
    if !request_is_current(&settings, &latest, true) {
        return Ok(skipped(&latest, Some(diagnostics)));
    }
    let detail = service.get_table_detail(&settings, &remote.id).await?;
    check_detail(&remote, &detail)?;
    if let Some(content) = detail.file_content {
        return commit(
            &app,
            &settings,
            &remote,
            Change::ForceDownload(content),
            diagnostics,
            "Forced download completed.",
        );
    }

    Ok(SyncResult {
        status: "error".to_string(),
        message: "Server did not return hotword content; local dictionary unchanged.".to_string(),
        remote_updated_at: settings.remote_hotword_updated_at.clone(),
        local_updated_at: settings.local_hotword_updated_at.clone(),
        diagnostics: Some(diagnostics),
    })
}

#[tauri::command]
pub async fn list_online_vocabularies() -> Result<Vec<BoostingTable>, String> {
    let settings = crate::storage::get_settings().map_err(|e| e.to_string())?;
    if settings.volc_access_key.is_empty()
        || settings.volc_secret_key.is_empty()
        || settings.volc_app_id.is_empty()
    {
        return Err("Please configure Volcengine AK, SK, and App ID first.".to_string());
    }
    let service = HotwordService::new();
    service.fetch_remote_tables(&settings).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> BoostingTable {
        BoostingTable {
            id: "id".into(),
            name: "voicex_hotwords".into(),
            app_id: "1".into(),
            create_time: String::new(),
            update_time: "2026-12-12T00:00:10Z".into(),
            word_count: 1,
            file_content: Some("remote".into()),
        }
    }

    #[test]
    fn listed_table_must_match_app_even_when_relinking_by_name() {
        let mut start = AppSettings {
            volc_app_id: "1".into(),
            online_hotword_id: "id".into(),
            ..Default::default()
        };
        let mut named = table();
        named.id = "other".into();
        named.name = "VoiceX_Hotwords".into();
        let tables = [named, table()];
        assert_eq!(
            find_remote_table(&tables, &start).unwrap().unwrap().id,
            "id"
        );
        start.online_hotword_id.clear();
        assert_eq!(
            find_remote_table(&tables, &start).unwrap().unwrap().id,
            "other"
        );
        start.volc_app_id = "2".into();
        assert!(find_remote_table(&tables, &start).is_err());
    }

    #[test]
    fn late_download_preserves_edits_and_reports_current_counts() {
        let start = AppSettings::default();
        let remote = table();
        let mut latest = start.clone();
        latest.max_recording_minutes = 10;
        latest.dictionary_text = "a\n a\nb".into();
        for change in [
            Change::Link,
            Change::Upload("old".into()),
            Change::Download("remote".into()),
        ] {
            assert!(!change.apply(&start, &mut latest, &remote));
            assert_eq!(latest.dictionary_text, "a\n a\nb");
            assert!(latest.remote_hotword_updated_at.is_empty());
        }
        let d = skipped(&latest, Some(SyncDiagnostics::new(&start, &remote, 1)))
            .diagnostics
            .unwrap();
        assert_eq!(d.local_word_count, 2);
        assert!(d.count_mismatch);

        assert!(Change::ForceDownload("remote".into()).apply(&start, &mut latest, &remote));
        assert_eq!(latest.max_recording_minutes, 10);
        assert_eq!(latest.dictionary_text, "remote");
        assert_eq!(latest.online_hotword_id, remote.id);
        assert_eq!(latest.remote_hotword_updated_at, remote.update_time);
    }

    #[test]
    fn force_cannot_cross_credentials_table_or_committed_version() {
        let start = AppSettings::default();
        let remote = table();
        for field in [
            |s: &mut AppSettings| s.volc_access_key = "changed".into(),
            |s: &mut AppSettings| s.volc_secret_key = "changed".into(),
            |s: &mut AppSettings| s.volc_app_id = "changed".into(),
            |s: &mut AppSettings| s.online_hotword_id = "changed".into(),
            |s: &mut AppSettings| s.remote_hotword_updated_at = "changed".into(),
        ] {
            let mut latest = start.clone();
            field(&mut latest);
            assert!(!Change::ForceDownload("remote".into()).apply(&start, &mut latest, &remote));
            assert!(latest.dictionary_text.is_empty());
        }
        let mut edited = start.clone();
        edited.local_hotword_updated_at = "edit".into();
        assert!(!request_is_current(&start, &edited, false));
    }

    #[test]
    fn unchanged_target_accepts_empty_content_but_rejects_a_different_revision() {
        let start = AppSettings {
            dictionary_text: "old".into(),
            ..Default::default()
        };
        let mut latest = start.clone();
        let mut remote = table();
        remote.word_count = 0;
        remote.file_content = Some(String::new());
        assert!(Change::Download(String::new()).apply(&start, &mut latest, &remote));
        assert!(latest.dictionary_text.is_empty());
        let mut detail = remote.clone();
        assert!(check_detail(&remote, &detail).is_ok());
        detail.update_time = "different".into();
        assert!(check_detail(&remote, &detail).is_err());
    }

    #[test]
    fn comparison_tolerates_exactly_one_second() {
        let last = chrono::DateTime::UNIX_EPOCH;
        assert!(!newer_than_sync(last + chrono::Duration::seconds(1), last));
        assert!(newer_than_sync(
            last + chrono::Duration::milliseconds(1001),
            last
        ));
    }
}
