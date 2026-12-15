//! Tauri owns the process-wide connection, cache and desktop notifications.
//! Schema, SQL transactions and sync changes are shared with the GPUI host.
use crate::commands::settings::AppSettings;
use crate::foreground_app::RecentTargetApp;
use crate::sync_v2::knowledge::KnowledgeFields;
use chrono::{Duration, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};
use uuid::Uuid;
#[cfg(test)]
pub(crate) use voicex_core::storage::write_settings_in;
use voicex_core::storage::{
    self as core_db, get_local_usage_stats_conn, insert_local_history_record_in,
    record_tts_usage_in, retention_candidates, search_history_in, HISTORY_ERROR_NONE,
    HISTORY_MODE_TRANSLATE_READ,
};
pub(crate) use voicex_core::storage::{
    get_or_create_device_id_conn, get_user_config_value_in, read_settings_for_update,
    set_user_config_value_in,
};
pub use voicex_core::storage::{
    AppUsageRange, AppUsageStat, DailyActivityPoint, DailyActivityResponse, HistoryRecord,
    HistoryRecordType, StorageError, TtsCounters, UsageStats, FEATURE_KIND_DICTATION,
    UNTRACKED_APP_KEY,
};

pub(crate) use voicex_core::storage::recent_apps::{
    get_recent_target_apps_in, remember_recent_target_app_in,
};

static DB: std::sync::OnceLock<Mutex<Connection>> = std::sync::OnceLock::new();
static SETTINGS_CACHE: SettingsCache = SettingsCache::new();
const UPDATER_CLIENT_ID_KEY: &str = "updater_client_id";

/// Write-through in-memory cache for [`AppSettings`].
///
/// Hot-path readers acquire only a shared read lock and avoid touching the
/// SQLite mutex, parsing JSON, or running migrations. Cache misses and writes
/// both run under the SQLite `DB` mutex so a slow read can never overwrite a
/// newer `save_settings`.
struct SettingsCache {
    slot: RwLock<Option<Arc<AppSettings>>>,
}

impl SettingsCache {
    const fn new() -> Self {
        Self {
            slot: RwLock::new(None),
        }
    }

    fn get(&self) -> Option<Arc<AppSettings>> {
        self.slot
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(Arc::clone)
    }

    fn set(&self, settings: Option<Arc<AppSettings>>) {
        *self.slot.write().unwrap_or_else(|e| e.into_inner()) = settings;
    }

    fn get_or_load_with<E>(
        &self,
        load: impl FnOnce() -> Result<AppSettings, E>,
    ) -> Result<Arc<AppSettings>, E> {
        if let Some(cached) = self.get() {
            return Ok(cached);
        }
        let loaded = Arc::new(load()?);
        self.set(Some(Arc::clone(&loaded)));
        Ok(loaded)
    }

    fn write_through<E>(
        &self,
        persist: impl FnOnce() -> Result<AppSettings, E>,
    ) -> Result<AppSettings, E> {
        let saved = persist()?;
        self.set(Some(Arc::new(saved.clone())));
        Ok(saved)
    }
}

pub fn init_database(path: &Path) -> Result<(), StorageError> {
    let conn = core_db::open_connection(path, crate::app_icons::seed_known_apps_in)?;
    super::history_search::init(path)?;
    if DB.set(Mutex::new(conn)).is_ok() {
        if let Err(err) = get_settings_cached() {
            log::warn!("Could not preload settings cache: {}", err);
        }
    }
    log::info!("Database initialized at {:?}", path);
    Ok(())
}
pub(crate) fn with_db<T, F>(f: F) -> Result<T, StorageError>
where
    F: FnOnce(&Connection) -> Result<T, StorageError>,
{
    let db = DB.get().ok_or(StorageError::NotInitialized)?;
    // A panic while the lock was held unwinds through any open transaction,
    // which rolls it back, so the connection is still consistent. Refusing it
    // would instead fail every later save until the app restarts.
    let conn = db.lock().unwrap_or_else(|poisoned| {
        log::warn!("Database lock was poisoned by a panic; recovering");
        db.clear_poison();
        poisoned.into_inner()
    });
    f(&conn)
}

pub fn search_history(
    limit: u32,
    offset: u32,
    query: &str,
    record_type: HistoryRecordType,
) -> Result<Vec<HistoryRecord>, StorageError> {
    with_db(|conn| search_history_in(conn, limit, offset, query, record_type, None))
}

/// Get history records, newest first, unfiltered.
pub fn get_history(limit: u32, offset: u32) -> Result<Vec<HistoryRecord>, StorageError> {
    search_history(limit, offset, "", HistoryRecordType::All)
}

/// Save one local recording and its usage and sync changes atomically.
pub fn insert_local_history_record(record: &HistoryRecord) -> Result<bool, StorageError> {
    with_db(|conn| insert_local_history_record_in(conn, record))
}

/// The text of this device's most recent successful dictation, as last
/// edited. Translate-and-read rows are reads, not dictations.
pub fn latest_dictation_text(device_id: &str) -> Result<Option<String>, StorageError> {
    with_db(|conn| {
        conn.query_row(
            "SELECT COALESCE(NULLIF(edited_text, ''), text)
             FROM history_record
             WHERE error_code = ?1 AND mode != ?2 AND TRIM(text) != ''
               AND (source_device_id = ?3 OR source_device_id IS NULL OR source_device_id = '')
             ORDER BY timestamp DESC
             LIMIT 1",
            params![HISTORY_ERROR_NONE, HISTORY_MODE_TRANSLATE_READ, device_id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(StorageError::from)
    })
}

/// The recording kept for a history record, if it has one.
pub fn history_audio_path(id: &str) -> Result<Option<String>, StorageError> {
    let path = with_db(|conn| {
        conn.query_row(
            "SELECT audio_path FROM history_record WHERE id = ?1",
            params![id],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()
        .map_err(StorageError::from)
    })?
    .flatten();
    Ok(path.filter(|path| !path.trim().is_empty()))
}

pub fn delete_history_record(id: &str) -> Result<(), StorageError> {
    with_db(|conn| core_db::delete_record_in(conn, id, |_| Ok(())))?;
    crate::post_edit::records::changed();
    Ok(())
}

pub(crate) fn flush_pending_audio_deletes_in(conn: &Connection) -> Result<usize, StorageError> {
    core_db::flush_pending_audio_deletes_in(conn, |_| Ok(()))
}

pub fn get_local_usage_stats(device_id: &str) -> Result<UsageStats, StorageError> {
    let trimmed = device_id.trim();
    if trimmed.is_empty() {
        return Ok(UsageStats::default());
    }

    with_db(|conn| get_local_usage_stats_conn(conn, trimmed))
}
/// Apply local retention in small batches, deleting files only after commit.
pub fn cleanup_history_retention(
    text_retention_days: u32,
    audio_retention_days: u32,
) -> Result<(), StorageError> {
    if text_retention_days == 0 && audio_retention_days == 0 {
        return Ok(());
    }
    let now = Utc::now();
    let cutoff =
        |days: u32| (days > 0).then(|| (now - Duration::days(i64::from(days))).to_rfc3339());
    let text = cutoff(text_retention_days);
    let audio = cutoff(audio_retention_days);
    let candidates = with_db(|conn| retention_candidates(conn, text.as_deref(), audio.as_deref()))?;

    // Bound the time a settings save or a new dictation waits on the writer.
    // A missing file counts as success, so an interrupted batch can be retried.
    let mut deleted = false;
    let mut result = Ok(());
    const BATCH_SIZE: usize = 8;
    for batch in candidates.chunks(BATCH_SIZE) {
        let ready = core_db::eligible_recordings(|_| Ok(()), batch);
        if ready.is_empty() {
            continue;
        }
        match with_db(|conn| core_db::apply_retention_batch(conn, &ready, |_| Ok(()))) {
            Ok(changed) => deleted |= changed,
            Err(err) => {
                // Do not remove more files if the database cannot record progress.
                result = Err(err);
                break;
            }
        }
    }
    if deleted {
        crate::post_edit::records::changed();
    }
    result
}

/// Commit the unpaired overview, device totals and Sync v2 revision together.
pub fn record_tts_usage(device_id: &str, delta: &TtsCounters) -> Result<(), StorageError> {
    with_db(|conn| record_tts_usage_in(conn, device_id, delta))
}

/// Get settings as a shared read-only snapshot from the write-through cache.
///
/// Prefer this on read-only hot paths to avoid cloning [`AppSettings`].
pub fn get_settings_cached() -> Result<Arc<AppSettings>, StorageError> {
    if let Some(cached) = SETTINGS_CACHE.get() {
        return Ok(cached);
    }
    with_db(|conn| SETTINGS_CACHE.get_or_load_with(|| read_settings_from_connection(conn)))
}

/// Get settings
pub fn get_settings() -> Result<AppSettings, StorageError> {
    get_settings_cached().map(|settings| (*settings).clone())
}

/// Read [`AppSettings`] from an existing database file without opening it for
/// writing or initializing global storage. Used by CLI tools that share the
/// desktop app's stored credentials and preferences.
pub fn load_settings_from_path(path: &Path) -> Result<AppSettings, StorageError> {
    let conn =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| StorageError::ConnectionFailed(e.to_string()))?;
    read_settings_from_connection(&conn)
}

pub(crate) fn read_settings_from_connection(
    conn: &Connection,
) -> Result<AppSettings, StorageError> {
    match read_settings_for_update(conn) {
        Err(StorageError::SerializeFailed(e)) => {
            log::warn!("Failed to parse settings, falling back to defaults: {}", e);
            Ok(AppSettings::default())
        }
        other => other,
    }
}

/// Save settings
pub fn save_settings(settings: &AppSettings) -> Result<(), StorageError> {
    save_settings_from_base(settings, None).map(|_| ())
}

pub(crate) fn save_settings_from_base(
    settings: &AppSettings,
    base: Option<KnowledgeFields>,
) -> Result<AppSettings, StorageError> {
    with_db(|conn| save_settings_from_base_in(conn, &SETTINGS_CACHE, settings, base))
}

fn save_settings_from_base_in(
    conn: &Connection,
    cache: &SettingsCache,
    settings: &AppSettings,
    base: Option<KnowledgeFields>,
) -> Result<AppSettings, StorageError> {
    cache.write_through(|| core_db::save_settings_from_base_in(conn, settings, base))
}

pub(crate) fn invalidate_settings_cache() {
    SETTINGS_CACHE.set(None);
}

pub fn get_recent_target_apps() -> Result<Vec<RecentTargetApp>, StorageError> {
    with_db(get_recent_target_apps_in)
}

pub fn remember_recent_target_app(app: &RecentTargetApp) -> Result<(), StorageError> {
    with_db(|conn| remember_recent_target_app_in(conn, app))
}

pub fn get_or_create_device_id() -> Result<String, StorageError> {
    // Hold one connection lock across the read and possible first write.
    with_db(get_or_create_device_id_conn)
}

/// Persistent random UUID used only for anonymous update-check deduplication on
/// the first-party mirror. Kept separate from `sync_device_id` and never synced.
pub fn get_or_create_updater_client_id() -> Result<String, StorageError> {
    with_db(get_or_create_updater_client_id_in)
}

fn get_or_create_updater_client_id_in(conn: &Connection) -> Result<String, StorageError> {
    if let Some(value) = get_user_config_value_in(conn, UPDATER_CLIENT_ID_KEY)? {
        if let Ok(parsed) = Uuid::parse_str(value.trim()) {
            return Ok(parsed.to_string());
        }
    }
    let new_id = Uuid::new_v4().to_string();
    set_user_config_value_in(conn, UPDATER_CLIENT_ID_KEY, &new_id)?;
    Ok(new_id)
}

/// Local device recovery obligations. These are intentionally outside
/// app_settings, which includes shared dictionary and correction rules.
pub(crate) fn get_output_mute_recovery() -> Result<Option<String>, StorageError> {
    get_user_config_value("output_mute_recovery")
}

pub(crate) fn save_output_mute_recovery(json: &str) -> Result<(), StorageError> {
    set_user_config_value("output_mute_recovery", json)
}

/// Machine-local cache of fetched LLM model lists (`user_config`, outside `app_settings`).
pub fn get_llm_model_cache() -> Result<Option<String>, StorageError> {
    get_user_config_value("llm_model_cache")
}

pub fn save_llm_model_cache(json: &str) -> Result<(), StorageError> {
    set_user_config_value("llm_model_cache", json)
}

fn get_user_config_value(key: &str) -> Result<Option<String>, StorageError> {
    with_db(|conn| get_user_config_value_in(conn, key))
}

fn set_user_config_value(key: &str, value: &str) -> Result<(), StorageError> {
    with_db(|conn| set_user_config_value_in(conn, key, value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use voicex_core::storage::{decode_settings, migrate_settings_blob};

    fn migrate_schema(conn: &Connection) -> Result<(), StorageError> {
        core_db::migrate_schema_with(conn, crate::app_icons::seed_known_apps_in)
    }

    #[test]
    fn queued_settings_save_preserves_a_newer_dictionary_and_accepts_local_edits() {
        let conn = Connection::open_in_memory().unwrap();
        migrate_schema(&conn).unwrap();
        let cache = SettingsCache::new();
        let mut draft = AppSettings::default();
        let base = KnowledgeFields::from(&draft);
        let mut remote = draft.clone();
        remote.dictionary_text = "synced".into();
        write_settings_in(&conn, &remote).unwrap();

        draft.ui_theme = "dark".into();
        let mut saved = save_settings_from_base_in(&conn, &cache, &draft, Some(base)).unwrap();
        assert_eq!(saved.dictionary_text, "synced");
        assert_eq!(saved.ui_theme, "dark");

        let base = KnowledgeFields::from(&saved);
        saved.dictionary_text = "edited".into();
        save_settings_from_base_in(&conn, &cache, &saved, Some(base)).unwrap();
        assert_eq!(
            read_settings_for_update(&conn).unwrap().dictionary_text,
            "edited"
        );
    }

    #[test]
    fn failed_settings_save_never_publishes_to_cache() {
        let conn = Connection::open_in_memory().unwrap();
        migrate_schema(&conn).unwrap();
        let cache = SettingsCache::new();
        save_settings_from_base_in(&conn, &cache, &AppSettings::default(), None).unwrap();
        let snapshot = cache.get().unwrap();
        conn.execute_batch(
            "CREATE TRIGGER refuse BEFORE UPDATE ON user_config
            BEGIN SELECT RAISE(ABORT, 'test write error'); END;",
        )
        .unwrap();
        let mut draft = (*snapshot).clone();
        draft.dictionary_text = "failed".into();
        assert!(save_settings_from_base_in(&conn, &cache, &draft, None).is_err());
        assert!(Arc::ptr_eq(&snapshot, &cache.get().unwrap()));
        assert_eq!(
            read_settings_for_update(&conn).unwrap().dictionary_text,
            snapshot.dictionary_text
        );
    }

    fn setup_conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute(
            "CREATE TABLE user_config (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
            [],
        )
        .unwrap();
        conn
    }

    #[test]
    fn recent_target_apps_use_capture_order_when_writes_arrive_out_of_order() {
        let conn = setup_conn();
        let app = |id: &str, name: &str, captured_at: &str| RecentTargetApp {
            platform: "macos".into(),
            app_name: name.into(),
            match_kind: "bundle_id".into(),
            match_value: id.into(),
            display_name: None,
            process_name: None,
            bundle_id: Some(id.into()),
            app_user_model_id: None,
            executable_path: None,
            last_seen_at: captured_at.into(),
        };
        let latest = app("com.example.a", "Current name", "2026-11-22T10:00:03+00:00");
        let other = app("com.example.b", "Other app", "2026-11-22T10:00:02+00:00");
        let stale = app("com.example.a", "Old name", "2026-11-22T10:00:01+00:00");
        for entry in [&latest, &other, &stale] {
            remember_recent_target_app_in(&conn, entry).unwrap();
        }
        assert_eq!(get_recent_target_apps_in(&conn).unwrap(), [latest, other]);
    }

    fn read_settings_blob(conn: &Connection) -> serde_json::Value {
        let json: String = conn
            .query_row(
                "SELECT value FROM user_config WHERE key = 'app_settings'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        serde_json::from_str(&json).unwrap()
    }

    #[test]
    fn migrate_gemini_live_provider_preserves_recognition_configuration() {
        let conn = setup_conn();
        let raw = serde_json::json!({
            "modelDefaultsVersion": 1,
            "asrProviderType": "gemini-live",
            "geminiApiKey": "example-key",
            "geminiLiveModel": "gemini-3.5-transcribe-live",
            "geminiModel": "gemini-3.5-transcribe",
            "geminiLanguage": "zh-en"
        });
        conn.execute(
            "INSERT INTO user_config (key,value) VALUES ('app_settings',?1)",
            params![raw.to_string()],
        )
        .unwrap();
        migrate_settings_blob(&conn);
        let migrated = read_settings_blob(&conn);
        assert_eq!(migrated["asrProviderType"], "gemini");
        assert_eq!(migrated["geminiRecognitionMode"], "realtime");
        for field in [
            "geminiApiKey",
            "geminiLiveModel",
            "geminiModel",
            "geminiLanguage",
        ] {
            assert_eq!(migrated[field], raw[field]);
        }
        migrate_settings_blob(&conn);
        assert_eq!(read_settings_blob(&conn), migrated);
        let settings: AppSettings = serde_json::from_value(migrated).unwrap();
        let config = crate::asr::AsrConfig::from(&settings);
        assert_eq!(
            config.provider_type,
            crate::asr::AsrProviderType::GeminiLive
        );
        assert!(!config.post_recording_batch_refine_enabled());
    }

    #[test]
    fn legacy_volc_tts_preserves_reading_and_translation_voices_across_migration() {
        use crate::tts::{controller, volcengine::SeedTtsModel};

        let conn = setup_conn();
        let speaker = "zh_male_liufei_uranus_bigtts";
        let legacy = serde_json::json!({
            "ttsProviderType": "volcengine",
            "volcTtsSpeaker": speaker,
            "volcTtsResourceId": "seed-icl-2.0",
            "ttsTranslateVoiceOverrides": {"volcengine": "translator-v2"}
        });
        conn.execute(
            "INSERT INTO user_config (key, value) VALUES ('app_settings', ?1)",
            [legacy.to_string()],
        )
        .unwrap();

        let check_voices = || {
            let settings = read_settings_for_update(&conn).unwrap();
            assert_eq!(settings.volc_tts_model, SeedTtsModel::V2);
            assert_eq!(settings.volc_tts_resource_id, "seed-icl-2.0");
            let request = controller::voice_request(&settings, "中文".into());
            assert_eq!(request.voice.as_deref(), Some(speaker));
            let key = controller::translate_voice_key(&settings);
            assert_eq!(
                settings.tts_translate_voice_overrides[&key],
                "translator-v2"
            );
        };
        check_voices();
        assert_eq!(read_settings_blob(&conn), legacy);
        migrate_settings_blob(&conn);
        check_voices();
        let saved = read_settings_blob(&conn);
        assert_eq!(saved["volcTtsModel"], "seed-tts-2.0");
        migrate_settings_blob(&conn);
        assert_eq!(read_settings_blob(&conn), saved);
    }

    #[test]
    fn settings_cache_avoids_redundant_reads_and_updates_on_write_through() {
        let cache = SettingsCache::new();
        let mut loads = 0usize;

        let first = cache
            .get_or_load_with(|| -> Result<AppSettings, &'static str> {
                loads += 1;
                let mut settings = AppSettings::default();
                settings.short_sentence_threshold = 9;
                Ok(settings)
            })
            .unwrap();
        let second = cache
            .get_or_load_with(|| -> Result<AppSettings, &'static str> {
                loads += 1;
                Ok(AppSettings::default())
            })
            .unwrap();
        assert_eq!(loads, 1);
        assert_eq!(first.short_sentence_threshold, 9);
        assert!(Arc::ptr_eq(&first, &second));

        let mut updated = AppSettings::default();
        updated.short_sentence_threshold = 17;
        updated
            .text_injection_overrides
            .push(crate::foreground_app::TextInjectionAppOverride {
                platform: " MACOS ".into(),
                match_kind: " bundle_id ".into(),
                match_value: " Com.Example.App ".into(),
                app_name: " Example ".into(),
                mode: " typing ".into(),
                skip_clipboard_restore: false,
            });
        updated.llm_volcengine_model = "doubao-seed-2-0-mini-260215".into();
        let canonical = decode_settings(serde_json::to_value(updated).unwrap()).unwrap();
        cache.write_through(|| Ok::<_, &str>(canonical)).unwrap();

        let after_write = cache.get().expect("cache populated after write-through");
        assert_eq!(after_write.short_sentence_threshold, 17);
        assert_eq!(after_write.text_injection_overrides.len(), 1);
        assert_eq!(after_write.text_injection_overrides[0].platform, "macos");
        assert_eq!(
            after_write.text_injection_overrides[0].match_value,
            "com.example.app"
        );
        assert_eq!(after_write.text_injection_overrides[0].mode, "typing");
        assert_eq!(
            after_write.llm_volcengine_model,
            crate::llm::default_volcengine_model()
        );
    }

    #[test]
    fn settings_cache_preserves_previous_value_when_persist_fails() {
        let cache = SettingsCache::new();
        let mut initial = AppSettings::default();
        initial.short_sentence_threshold = 12;
        cache.write_through(|| Ok::<_, &str>(initial)).unwrap();

        let err = cache.write_through(|| Err("disk full")).unwrap_err();
        assert_eq!(err, "disk full");

        let current = cache.get().expect("previous cached value retained");
        assert_eq!(current.short_sentence_threshold, 12);
    }

    #[test]
    fn updater_client_id_is_persistent_and_isolated_from_sync_device_id() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE user_config (key TEXT PRIMARY KEY, value TEXT NOT NULL);")
            .unwrap();

        set_user_config_value_in(&conn, "sync_device_id", "  ").unwrap();
        let sync_id = get_or_create_device_id_conn(&conn).unwrap();
        assert!(Uuid::parse_str(&sync_id).is_ok());
        assert_eq!(sync_id, get_or_create_device_id_conn(&conn).unwrap());
        let first = get_or_create_updater_client_id_in(&conn).unwrap();
        let second = get_or_create_updater_client_id_in(&conn).unwrap();

        assert_eq!(first, second);
        assert_ne!(first, sync_id);
        let parsed = Uuid::parse_str(&first).unwrap();
        assert_eq!(parsed.get_version_num(), 4);
    }

    #[test]
    fn failed_icon_seed_keeps_the_schema_eligible_for_retry() {
        // Failed icon seeding must abort the migration so user_version stays 0
        // and the next startup retries cleanly once the fault clears.
        let retry_conn = Connection::open_in_memory().unwrap();
        retry_conn
            .execute_batch(
                "CREATE TABLE user_config (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 INSERT INTO user_config (key, value) VALUES (
                     'recent_target_apps',
                     '[{\"platform\":\"macos\",\"appName\":\"Notes\",\"matchKind\":\"bundle_id\",\"matchValue\":\"com.apple.notes\",\"displayName\":\"Notes\",\"processName\":\"Notes\",\"bundleId\":\"com.apple.notes\",\"executablePath\":null,\"lastSeenAt\":\"2026-04-01T10:00:00Z\"}]'
                 );",
            )
            .unwrap();
        crate::app_icons::create_schema(&retry_conn).unwrap();
        retry_conn
            .execute_batch(
                "CREATE TRIGGER fail_icon_seed BEFORE INSERT ON app_icon_index
                 BEGIN SELECT RAISE(ABORT, 'forced seed failure'); END;",
            )
            .unwrap();
        assert!(migrate_schema(&retry_conn).is_err());
        assert_eq!(
            retry_conn
                .query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))
                .unwrap(),
            0
        );

        retry_conn
            .execute("DROP TRIGGER fail_icon_seed", [])
            .unwrap();
        migrate_schema(&retry_conn).unwrap();
        assert_eq!(
            retry_conn
                .query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))
                .unwrap(),
            1
        );
        let seeded: i64 = retry_conn
            .query_row("SELECT COUNT(*) FROM app_icon_index", [], |row| row.get(0))
            .unwrap();
        assert_eq!(seeded, 1);
    }
}
