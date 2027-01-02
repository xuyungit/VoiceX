//! Database operations

use crate::settings::AppSettings;
use crate::sync_v2::knowledge::KnowledgeFields;
use chrono::{DateTime, Duration, Local, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub(crate) mod audio_delete;
mod history_query;
use history_query::count_history_in;
pub use history_query::{HistoryRecordType, history_keywords, search_history_in};
pub mod edits;
#[cfg(feature = "history-search")]
pub mod history_search;
pub mod recent_apps;
pub const HISTORY_ERROR_NONE: i32 = 0;
pub const HISTORY_ERROR_ASR_FAILED: i32 = 1;

/// History `mode` of a translate-and-read record: the translation is the
/// text, the selection is the original, and there is no audio. Rows with this
/// mode never leave the machine or contribute to dictation counters.
pub const HISTORY_MODE_TRANSLATE_READ: &str = "translate_read";

/// History `mode` prefix of a translated dictation (`translate_en`,
/// `translate_en_hands_free`, ...).
pub const HISTORY_MODE_TRANSLATE_PREFIX: &str = "translate_en";

/// Failed recordings and translate-and-read rows stay local and uncounted.
/// Counting translations would inflate characters per minute with zero-duration text.
pub fn is_successful_dictation(mode: &str, error_code: i32) -> bool {
    error_code == HISTORY_ERROR_NONE && mode != HISTORY_MODE_TRANSLATE_READ
}
const DAILY_USAGE_BACKFILL_KEY: &str = "daily_usage_backfilled_v1";
pub const FEATURE_KIND_DICTATION: &str = "dictation";
pub const UNTRACKED_APP_KEY: &str = "__untracked__";

/// Current SQLite schema & data migration version tracked via `PRAGMA user_version`.
///
/// - Version `0`: Fresh databases and any pre-versioned legacy databases (<= v0.22.1).
/// - Version `1`: Baseline schema + all legacy idempotent migrations/backfills.
/// - Version `2`: Local connection registry and per-task models.
///
/// Whenever a new table, column, index, or one-time data/settings migration is added,
/// bump `CURRENT_SCHEMA_VERSION` and append an `if version < N` step in `migrate_schema`.
pub const CURRENT_SCHEMA_VERSION: i32 = 3;

// This is a complete, standalone SQLite snapshot (including committed WAL pages).
// It contains private data. Never include it in diagnostics or sync.
pub fn upgrade_snapshot(path: &Path) -> PathBuf {
    path.with_extension("pre-services.sqlite3")
}
fn prepare_upgrade(conn: &Connection, version: i32) -> Result<(), StorageError> {
    let Some(path) = conn.path().filter(|p| !p.is_empty()) else {
        return Ok(());
    };
    let original = upgrade_snapshot(Path::new(path));
    let previous = Path::new(path).with_extension("pre-bailian.sqlite3");
    if version > CURRENT_SCHEMA_VERSION {
        return Ok(());
    }
    if version == CURRENT_SCHEMA_VERSION {
        for backup in [original, previous] {
            if backup
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age.as_secs() >= 7 * 86400)
            {
                if let Err(e) = std::fs::remove_file(backup) {
                    log::warn!("Cannot expire upgrade snapshot: {e}");
                }
            }
        }
        return Ok(());
    }
    let backup = if version == 2 { previous } else { original };
    if !conn.table_exists(None, "user_config")? {
        return Ok(());
    }
    // Refuse corrupt legacy JSON before even the baseline migration can write.
    if let Some(json) = get_user_config_value_in(conn, "app_settings")? {
        serde_json::from_str(&json)
            .and_then(decode_settings)
            .map_err(|e| StorageError::SerializeFailed(e.to_string()))?;
    }
    let io = |e: std::io::Error| StorageError::ConnectionFailed(e.to_string());
    let tmp = backup.with_extension(format!("{}.tmp", Uuid::new_v4()));
    let mut file = std::fs::OpenOptions::new();
    file.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        file.mode(0o600);
    }
    file.open(&tmp).map_err(io)?;
    let result = (|| {
        conn.execute("VACUUM INTO ?1", [tmp.to_string_lossy().as_ref()])?;
        let check = Connection::open_with_flags(&tmp, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let status: String = check.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
        if status != "ok" {
            return Err(StorageError::ConnectionFailed(
                "Invalid upgrade snapshot".into(),
            ));
        }
        drop(check);
        std::fs::rename(&tmp, backup).map_err(io)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}

fn read_user_version(conn: &Connection) -> Result<i32, StorageError> {
    conn.query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(StorageError::from)
}

fn write_user_version(conn: &Connection, version: i32) -> Result<(), StorageError> {
    conn.execute_batch(&format!("PRAGMA user_version = {version};"))
        .map_err(StorageError::from)
}

/// Ensure the database schema and one-time backfills are up to date for
/// `CURRENT_SCHEMA_VERSION`.
///
/// Databases already at `CURRENT_SCHEMA_VERSION` take a zero-write fast path.
/// Legacy databases (`user_version == 0`) run the full idempotent baseline migration
/// once and advance to `CURRENT_SCHEMA_VERSION`. Databases from a newer app version
/// (`user_version > CURRENT_SCHEMA_VERSION`) are rejected so an older build cannot
/// silently overwrite newer schema data.
pub fn migrate_schema_with(
    conn: &Connection,
    seed_icons: impl FnOnce(&Connection) -> Result<(), StorageError>,
) -> Result<(), StorageError> {
    let version = read_user_version(conn)?;
    prepare_upgrade(conn, version)?;
    if version == CURRENT_SCHEMA_VERSION {
        return Ok(());
    }
    if version > CURRENT_SCHEMA_VERSION {
        return Err(StorageError::ConnectionFailed(format!(
            "Database schema version ({version}) is newer than this version of VoiceX supports ({CURRENT_SCHEMA_VERSION}); please upgrade VoiceX"
        )));
    }

    if version < 1 {
        migrate_to_v1(conn)?;
        seed_icons(conn)?;
        write_user_version(conn, 1)?;
    }

    // V3 folds the legacy-to-registry import and the V2 Bailian repair into
    // the same transaction so no intermediate, split version is exposed.
    if version < 3 {
        let tx = conn.unchecked_transaction()?;
        if get_user_config_value_in(&tx, "app_settings")?.is_some() {
            let mut settings = read_settings_for_update(&tx)?;
            settings.services.upgrade_bailian();
            // The hydrated flat fields still represent the pre-merge routes.
            // Refuse to persist if any proposed binding would send a different
            // credential or address to an adapter.
            for slot in crate::settings::services::BAILIAN_ROUTES {
                if let Some(account) = settings.services.bound(slot)
                    && account.for_slot(slot).as_ref() != Some(&settings.access(slot))
                {
                    return Err(StorageError::SerializeFailed(
                        "Bailian adapter migration mismatch".into(),
                    ));
                }
            }
            write_settings_in(&tx, &settings)?;
            let restored = read_settings_for_update(&tx)?;
            // Compare the full hydrated adapters too. Checking only connection
            // IDs would miss a dropped mode, address, or non-default parameter.
            let snapshot = |s: &AppSettings| {
                serde_json::to_value(s).map_err(|e| StorageError::SerializeFailed(e.to_string()))
            };
            if snapshot(&restored)? != snapshot(&settings)? {
                return Err(StorageError::SerializeFailed(
                    "Connection migration mismatch".into(),
                ));
            }
        }
        write_user_version(&tx, CURRENT_SCHEMA_VERSION)?;
        tx.commit()?;
    }
    log::info!(
        "Database schema migrated from v{} to v{}",
        version,
        CURRENT_SCHEMA_VERSION
    );
    Ok(())
}

/// Open an explicitly selected database. A host with native app metadata
/// can seed its icon index before the schema version is advanced.
pub fn open_connection(
    path: &Path,
    seed_icons: impl FnOnce(&Connection) -> Result<(), StorageError>,
) -> Result<Connection, StorageError> {
    let mut conn =
        Connection::open(path).map_err(|e| StorageError::ConnectionFailed(e.to_string()))?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    // Explicit transactions on this connection read before writing. In WAL mode
    // a concurrent sync commit would make that snapshot impossible to upgrade.
    // Reserve the writer at BEGIN, while normal history readers stay concurrent.
    conn.set_transaction_behavior(rusqlite::TransactionBehavior::Immediate);
    // Keep the journal mode used by the old application's history readers.
    let current_journal: String = conn
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .map_err(|e| StorageError::ConnectionFailed(e.to_string()))?;
    if !current_journal.eq_ignore_ascii_case("wal") {
        let journal: String = conn
            .query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))
            .map_err(|e| StorageError::ConnectionFailed(e.to_string()))?;
        if !journal.eq_ignore_ascii_case("wal") {
            return Err(StorageError::ConnectionFailed(format!(
                "Expected WAL journal mode, got {journal}"
            )));
        }
    }

    migrate_schema_with(&conn, seed_icons)?;

    Ok(conn)
}

pub struct Database {
    conn: Connection,
    recordings: PathBuf,
}

impl Database {
    /// Open exactly this data directory, with no environment or application defaults.
    pub fn open(dir: &Path) -> Result<Self, StorageError> {
        let dir = dir
            .canonicalize()
            .map_err(|e| StorageError::ConnectionFailed(e.to_string()))?;
        let path = dir.join("voicex.db");
        let conn = open_connection(&path, |_| Ok(()))?;
        Ok(Self {
            conn,
            recordings: dir.join("recordings"),
        })
    }

    /// The sibling of this database, never a directory supplied by a recording row.
    pub fn recordings_dir(&self) -> &Path {
        &self.recordings
    }

    pub fn into_connection(self) -> Connection {
        self.conn
    }

    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    pub fn close(self) -> Result<(), StorageError> {
        self.conn.close().map_err(|(_, e)| StorageError::from(e))
    }

    pub fn get_settings(&self) -> Result<AppSettings, StorageError> {
        read_settings_for_update(&self.conn)
    }

    pub fn save_settings(&self, settings: &AppSettings) -> Result<(), StorageError> {
        self.save_settings_from_base(settings, None).map(|_| ())
    }

    pub fn save_settings_from_base(
        &self,
        settings: &AppSettings,
        base: Option<KnowledgeFields>,
    ) -> Result<AppSettings, StorageError> {
        save_settings_from_base_in(&self.conn, settings, base)
    }

    /// Keep opaque IDs so a settings save never overwrites an unknown HUD style.
    pub fn hud_visual_style(&self) -> Result<Option<String>, StorageError> {
        get_user_config_value_in(&self.conn, "hud_visual_style")
    }
    pub fn set_hud_visual_style(&self, id: &str) -> Result<(), StorageError> {
        set_user_config_value_in(&self.conn, "hud_visual_style", id)
    }
    pub fn get_or_create_updater_client_id(&self) -> Result<String, StorageError> {
        get_or_create_updater_client_id_in(&self.conn)
    }
    pub fn get_or_create_device_id(&self) -> Result<String, StorageError> {
        get_or_create_device_id_conn(&self.conn)
    }
    pub fn insert_local_history_record(
        &self,
        record: &HistoryRecord,
    ) -> Result<bool, StorageError> {
        insert_local_history_record_in(&self.conn, record)
    }
    /// A successful insert is already committed when retention starts. As in
    /// HistoryService, report cleanup separately and never retry the insert for it.
    pub fn persist_record(&self, mut record: HistoryRecord) -> Result<bool, StorageError> {
        let settings = self.get_settings()?;
        if record.source_device_id.is_none() {
            record.source_device_id = Some(self.get_or_create_device_id()?);
        }
        let inserted = self.insert_local_history_record(&record)?;
        if inserted {
            self.apply_policy(&settings);
        }
        Ok(inserted)
    }
    fn apply_policy(&self, settings: &AppSettings) {
        if let Err(e) = self
            .cleanup_history_retention(settings.text_retention_days, settings.audio_retention_days)
        {
            log::warn!("History retention cleanup failed: {e}");
        }
    }

    pub fn history_page(
        &self,
        limit: u32,
        offset: u32,
        query: &str,
        kind: HistoryRecordType,
        app: Option<&str>,
    ) -> Result<Vec<HistoryRecord>, StorageError> {
        if offset == 0
            && query.trim().is_empty()
            && matches!(kind, HistoryRecordType::All)
            && app.is_none_or(|s| s.trim().is_empty())
        {
            self.apply_policy(&self.get_settings()?);
        }
        search_history_in(&self.conn, limit, offset, query, kind, app)
    }
    pub fn count_history(
        &self,
        query: &str,
        kind: HistoryRecordType,
        app: Option<&str>,
    ) -> Result<u32, StorageError> {
        count_history_in(&self.conn, query, kind, app)
    }
    pub fn get_history(&self, limit: u32, offset: u32) -> Result<Vec<HistoryRecord>, StorageError> {
        search_history_in(&self.conn, limit, offset, "", HistoryRecordType::All, None)
    }
    pub fn get_local_usage_stats(&self, id: &str) -> Result<UsageStats, StorageError> {
        get_local_usage_stats_conn(&self.conn, id)
    }
    pub fn record_tts_usage(&self, id: &str, delta: &TtsCounters) -> Result<(), StorageError> {
        record_tts_usage_in(&self.conn, id, delta)
    }
    pub fn history_record(&self, id: &str) -> Result<HistoryRecord, StorageError> {
        self.conn
            .query_row(
                &format!(
                    "SELECT {HISTORY_RECORD_SELECT_COLUMNS} FROM history_record h
                      LEFT JOIN device_registry d ON d.device_id = h.source_device_id
                      WHERE h.id = ?1"
                ),
                [id],
                map_history_record_row,
            )
            .optional()?
            .ok_or_else(|| StorageError::NotFound(id.into()))
    }

    fn audio_path(&self, id: &str) -> Result<Option<String>, StorageError> {
        Ok(self
            .conn
            .query_row(
                "SELECT audio_path FROM history_record WHERE id = ?1",
                [id],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }

    /// The UI supplies only a record ID. Check the same recording boundary
    /// as retention and deletion before handing the path to the audio worker.
    pub fn history_recording(&self, id: &str) -> Result<PathBuf, StorageError> {
        let path = self
            .audio_path(id)?
            .ok_or_else(|| StorageError::NotFound(id.into()))?;
        check_recording_path(&self.recordings, &path)?;
        Ok(PathBuf::from(path))
    }

    pub fn delete_history_record(&self, id: &str) -> Result<(), StorageError> {
        delete_record_in(&self.conn, id, |path| {
            check_recording_path(&self.recordings, path)
        })
    }

    pub fn cleanup_history_retention(
        &self,
        text_days: u32,
        audio_days: u32,
    ) -> Result<(), StorageError> {
        if text_days == 0 && audio_days == 0 {
            return Ok(());
        }
        self.plan_retention(text_days, audio_days)?.execute()
    }

    /// Separate selection from pruning. A later write-back must still match
    /// the exact row and recording selected, even after the writer is released.
    pub fn plan_retention(
        &self,
        text_retention_days: u32,
        audio_retention_days: u32,
    ) -> Result<RetentionPlan<'_>, StorageError> {
        let now = Utc::now();
        let cutoff =
            |days: u32| (days > 0).then(|| (now - Duration::days(i64::from(days))).to_rfc3339());
        let text = cutoff(text_retention_days);
        let audio = cutoff(audio_retention_days);

        let candidates = retention_candidates(&self.conn, text.as_deref(), audio.as_deref())?;
        Ok(RetentionPlan {
            db: self,
            candidates,
        })
    }
    pub fn discard_unreferenced_recording(&self, path: &str) -> Result<(), StorageError> {
        audio_delete::enqueue_path(&self.conn, path)?;
        self.flush_pending_audio_deletes().map(|_| ())
    }

    pub fn flush_pending_audio_deletes(&self) -> Result<usize, StorageError> {
        crate::sync_v2::store::flush_pending_audio_deletes_in(&self.conn, &self.recordings)
    }
}
pub struct RetentionPlan<'a> {
    db: &'a Database,
    candidates: Vec<RetentionCandidate>,
}
impl RetentionPlan<'_> {
    pub fn execute(self) -> Result<(), StorageError> {
        for batch in self.candidates.chunks(8) {
            let ready = eligible_recordings(
                |path| check_recording_path(&self.db.recordings, path),
                batch,
            );
            if !ready.is_empty() {
                apply_retention_batch(&self.db.conn, &ready, |path| {
                    check_recording_path(&self.db.recordings, path)
                })?;
            }
        }
        Ok(())
    }
}
/// Version 1 baseline migration: idempotently creates all tables/columns/indexes
/// and runs every legacy one-time backfill so both fresh installs and any
/// pre-versioned (`user_version == 0`) database upgrade cleanly.
fn migrate_to_v1(conn: &Connection) -> Result<(), StorageError> {
    // Create tables
    conn.execute_batch(r#"
        CREATE TABLE IF NOT EXISTS history_record (
            id TEXT PRIMARY KEY,
            timestamp TEXT NOT NULL,
            text TEXT NOT NULL,
            original_text TEXT,
            ai_correction_applied INTEGER DEFAULT 0,
            llm_invoked INTEGER DEFAULT 0,
            mode TEXT NOT NULL,
            duration_ms INTEGER NOT NULL,
            audio_path TEXT,
            is_final INTEGER DEFAULT 1,
            error_code INTEGER DEFAULT 0,
            error_message TEXT,
            source_device_id TEXT,
            asr_model_name TEXT,
            llm_model_name TEXT
        );

        CREATE TABLE IF NOT EXISTS usage_stats (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            total_duration_ms INTEGER DEFAULT 0,
            total_characters INTEGER DEFAULT 0,
            llm_correction_count INTEGER DEFAULT 0,
            last_updated TEXT
        );

        CREATE TABLE IF NOT EXISTS device_usage_stats (
            device_id TEXT PRIMARY KEY,
            total_duration_ms INTEGER DEFAULT 0,
            total_characters INTEGER DEFAULT 0,
            llm_correction_count INTEGER DEFAULT 0,
            last_updated TEXT
        );

        CREATE TABLE IF NOT EXISTS user_config (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS device_registry (
            device_id TEXT PRIMARY KEY,
            device_name TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );

        INSERT OR IGNORE INTO usage_stats (id, total_duration_ms, total_characters, llm_correction_count)
        VALUES (1, 0, 0, 0);
    "#)?;

    ensure_column(
        conn,
        "usage_stats",
        "total_recording_count",
        "INTEGER DEFAULT 0",
    )?;
    ensure_column(
        conn,
        "device_usage_stats",
        "total_recording_count",
        "INTEGER DEFAULT 0",
    )?;

    // Reading (TTS) counters. Unlike the dictation counters below there is
    // nothing to backfill them from: plain reads leave no history row at all,
    // and translate-and-read rows are deliberately kept out of the counters.
    // They start at zero and count only reads made from here on.
    for table in ["usage_stats", "device_usage_stats"] {
        for column in TTS_COUNTER_COLUMNS {
            ensure_column(conn, table, column, "INTEGER DEFAULT 0")?;
        }
    }

    ensure_column(conn, "history_record", "source_device_id", "TEXT")?;
    ensure_column(conn, "history_record", "llm_invoked", "INTEGER DEFAULT 0")?;
    ensure_column(conn, "history_record", "error_message", "TEXT")?;
    ensure_column(conn, "history_record", "asr_model_name", "TEXT")?;
    ensure_column(conn, "history_record", "llm_model_name", "TEXT")?;
    ensure_column(conn, "history_record", "edited_text", "TEXT")?;
    ensure_column(conn, "history_record", "edit_source", "TEXT")?;
    ensure_column(conn, "history_record", "edited_at", "TEXT")?;
    ensure_column(conn, "history_record", "target_app_platform", "TEXT")?;
    ensure_column(conn, "history_record", "target_app_key", "TEXT")?;
    ensure_column(conn, "history_record", "target_app_name", "TEXT")?;

    // History pages and retention cleanup all order or filter by timestamp;
    // without this every page is a full scan plus a sort.
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS history_record_time ON history_record(timestamp DESC);
         CREATE TABLE IF NOT EXISTS daily_usage_stats (
             device_id TEXT NOT NULL,
             local_date TEXT NOT NULL,
             feature_kind TEXT NOT NULL,
             platform TEXT NOT NULL,
             app_key TEXT NOT NULL,
             app_name TEXT NOT NULL,
             usage_count INTEGER NOT NULL DEFAULT 0,
             total_characters INTEGER NOT NULL DEFAULT 0,
             total_duration_ms INTEGER NOT NULL DEFAULT 0,
             llm_count INTEGER NOT NULL DEFAULT 0,
             last_used_at TEXT NOT NULL,
             PRIMARY KEY (device_id, local_date, feature_kind, platform, app_key)
         );
         CREATE INDEX IF NOT EXISTS daily_usage_stats_date_idx
             ON daily_usage_stats(device_id, feature_kind, local_date);",
    )?;

    migrate_recording_counts(conn)?;
    migrate_daily_usage_stats(conn)?;

    // Upgrade the persisted settings blob in place (e.g. legacy single custom
    // LLM endpoint -> named endpoints array). Best-effort: never block startup.
    migrate_settings_blob(conn);

    crate::storage::edits::create_schema(conn)?;
    crate::sync_v2::store::init_schema(conn)?;
    create_icon_schema(conn)?;
    Ok(())
}

/// The text of this device's most recent successful dictation, as last
/// edited. Translate-and-read rows are reads, not dictations.
pub fn latest_dictation_text_in(
    conn: &Connection,
    device_id: &str,
) -> Result<Option<String>, StorageError> {
    conn.query_row(
        "SELECT edited_text, edit_source IS 'manual', text
             FROM history_record
             WHERE error_code = ?1 AND mode != ?2 AND TRIM(text) != ''
               AND (source_device_id = ?3 OR source_device_id IS NULL OR source_device_id = '')
             ORDER BY timestamp DESC
             LIMIT 1",
        params![HISTORY_ERROR_NONE, HISTORY_MODE_TRANSLATE_READ, device_id],
        |row| match visible_history_edit(row.get(0)?, row.get(1)?) {
            Some(edited) => Ok(edited),
            None => row.get(2),
        },
    )
    .optional()
    .map_err(StorageError::from)
}

/// Keep counted IDs after text deletion so a repeated ID cannot increase lifetime counts.
fn migrate_recording_counts(conn: &Connection) -> Result<(), StorageError> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS counted_recordings (record_id TEXT PRIMARY KEY);",
    )?;
    tx.execute(
        "INSERT OR IGNORE INTO counted_recordings (record_id)
         SELECT id FROM history_record WHERE error_code = ?1 AND mode != ?2",
        params![HISTORY_ERROR_NONE, HISTORY_MODE_TRANSLATE_READ],
    )?;
    // Preserve lifetime totals when older history has already been deleted.
    tx.execute(
        "UPDATE usage_stats SET total_recording_count =
             MAX(total_recording_count, (SELECT COUNT(*) FROM counted_recordings))
         WHERE id = 1",
        [],
    )?;
    tx.execute(
        "UPDATE device_usage_stats SET total_recording_count = MAX(total_recording_count, (
             SELECT COUNT(*) FROM history_record
             WHERE error_code = ?1 AND mode != ?2
               AND (source_device_id = device_usage_stats.device_id
                    OR source_device_id IS NULL OR source_device_id = '')
         ))",
        params![HISTORY_ERROR_NONE, HISTORY_MODE_TRANSLATE_READ],
    )?;
    tx.commit().map_err(StorageError::from)
}

fn count_recording_conn(conn: &Connection, record: &HistoryRecord) -> Result<(), StorageError> {
    let counted = conn.execute(
        "INSERT OR IGNORE INTO counted_recordings (record_id) VALUES (?1)",
        params![record.id],
    )?;
    if counted == 1 {
        conn.execute(
            "UPDATE usage_stats SET total_recording_count = total_recording_count + 1 WHERE id = 1",
            [],
        )?;
    }
    Ok(())
}

/// Run the same ordered transforms before decoding old settings and when upgrading
/// a database. The legacy single endpoint must precede adding a Gemini relay.
fn migrate_settings(value: &mut serde_json::Value) -> Vec<&'static str> {
    use crate::settings::*;

    type Step = (&'static str, fn(&mut serde_json::Value) -> bool);
    const STEPS: &[Step] = &[
        ("custom LLM endpoints", migrate_llm_custom_endpoints),
        ("Gemini relay", migrate_non_official_gemini_endpoint),
        (
            "override restore flag",
            migrate_text_injection_override_restore_flag,
        ),
        ("OpenAI refine model", migrate_openai_refine_model),
        ("hotkey digit key codes", migrate_hotkey_digit_key_codes),
        ("Volcengine reasoning", migrate_volcengine_minimal_effort),
        ("Volcengine model", migrate_retired_volcengine_default),
        ("scheduled model defaults", migrate_scheduled_model_defaults),
        (
            "ASR models",
            crate::settings::asr::migrate_known_model_settings,
        ),
        ("Volcengine TTS", migrate_legacy_volc_tts_model),
        ("Reading voices", migrate_reading_voices),
        ("Voice model scopes", migrate_voice_scopes),
        ("TTS provider", migrate_tts_provider_without_system_voice),
        ("hotkey default", migrate_hotkey_defaults),
    ];

    let mut changed = Vec::new();
    for &(name, apply) in STEPS {
        if apply(value) {
            changed.push(name);
        }
    }
    changed
}

/// Persist upgrades once to stabilize generated endpoint IDs and drop legacy fields.
/// Failure leaves the original blob in place. Reads still migrate it in memory.
pub fn migrate_settings_blob(conn: &Connection) {
    let json = match get_user_config_value_in(conn, "app_settings") {
        Ok(Some(json)) => json,
        Ok(None) => return,
        Err(e) => {
            log::warn!("Settings migration skipped (read failed): {}", e);
            return;
        }
    };
    let mut value = match serde_json::from_str(&json) {
        Ok(value) => value,
        Err(e) => {
            log::warn!("Settings migration skipped (parse failed): {}", e);
            return;
        }
    };

    let changed = migrate_settings(&mut value);
    if changed.is_empty() {
        return;
    }
    let settings: AppSettings = match serde_json::from_value(value) {
        Ok(settings) => settings,
        Err(e) => {
            log::warn!("Settings migration skipped (deserialize failed): {}", e);
            return;
        }
    };
    // This step still runs on schema 0. Keep the v1 representation until
    // the v2 transaction can commit credentials and version together.
    match serde_json::to_string(&settings)
        .map_err(|e| StorageError::SerializeFailed(e.to_string()))
        .and_then(|json| set_user_config_value_in(conn, "app_settings", &json))
    {
        Ok(()) => log::info!("Migrated persisted settings: {}", changed.join(", ")),
        Err(e) => log::warn!("Settings migration write-back failed: {}", e),
    }
}

/// History record
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryRecord {
    pub id: String,
    pub timestamp: String,
    pub text: String,
    pub original_text: Option<String>,
    pub ai_correction_applied: bool,
    pub llm_invoked: bool,
    pub mode: String,
    pub duration_ms: i64,
    pub audio_path: Option<String>,
    pub is_final: bool,
    pub error_code: i32,
    pub error_message: Option<String>,
    pub source_device_id: Option<String>,
    pub source_device_name: Option<String>,
    pub asr_model_name: Option<String>,
    pub llm_model_name: Option<String>,
    /// The user's final version when it differs from `text`, which stays the
    /// output VoiceX produced. Local only: never part of the sync payload.
    #[serde(default)]
    pub edited_text: Option<String>,
    /// Target application that received the injected text. Local only.
    #[serde(default)]
    pub target_app_platform: Option<String>,
    #[serde(default)]
    pub target_app_key: Option<String>,
    #[serde(default)]
    pub target_app_name: Option<String>,
    /// True when concurrent manual edits created a recoverable alternative branch.
    #[serde(default)]
    pub has_edit_conflict: bool,
    /// Active edit version ID currently displayed for this record (S3 parent snapshot).
    #[serde(default)]
    pub active_edit_id: Option<String>,
}

impl HistoryRecord {
    pub(crate) fn text_result(text: String, mode: &str) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            text,
            original_text: None,
            ai_correction_applied: false,
            llm_invoked: false,
            mode: mode.into(),
            duration_ms: 0,
            audio_path: None,
            is_final: true,
            error_code: 0,
            error_message: None,
            source_device_id: None,
            source_device_name: None,
            asr_model_name: None,
            llm_model_name: None,
            edited_text: None,
            target_app_platform: None,
            target_app_key: None,
            target_app_name: None,
            has_edit_conflict: false,
            active_edit_id: None,
        }
    }

    pub fn failed_asr(draft: String, mode: &str, model: Option<String>, reason: String) -> Self {
        Self {
            error_code: HISTORY_ERROR_ASR_FAILED,
            error_message: Some(reason),
            asr_model_name: model,
            ..Self::text_result(draft, mode)
        }
    }

    pub fn translated_reading(source: String, translated: String, model: String) -> Self {
        Self {
            original_text: Some(source),
            ai_correction_applied: true,
            llm_invoked: true,
            llm_model_name: Some(model),
            ..Self::text_result(translated, HISTORY_MODE_TRANSLATE_READ)
        }
    }
}

const HISTORY_RECORD_SELECT_COLUMNS: &str = "h.id, h.timestamp, h.text, h.original_text, h.ai_correction_applied, h.llm_invoked, h.mode, h.duration_ms, h.audio_path, h.is_final, h.error_code, h.error_message, h.source_device_id, d.device_name, h.asr_model_name, h.llm_model_name, h.edited_text, h.target_app_platform, h.target_app_key, h.target_app_name, COALESCE(h.has_edit_conflict, 0), h.active_edit_id, h.edit_source IS 'manual'";

// Old clients may have synced an empty observation. Hide it without
// modifying the version graph or the parent for the next manual edit.
fn visible_history_edit(edited: Option<String>, manual: bool) -> Option<String> {
    edited.filter(|text| manual || !crate::post_edit::range::is_blank_text(text))
}

fn map_history_record_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<HistoryRecord> {
    Ok(HistoryRecord {
        id: row.get(0)?,
        timestamp: row.get(1)?,
        text: row.get(2)?,
        original_text: row.get(3)?,
        ai_correction_applied: row.get::<_, i32>(4)? != 0,
        llm_invoked: row.get::<_, i32>(5)? != 0,
        mode: row.get(6)?,
        duration_ms: row.get(7)?,
        audio_path: row.get(8)?,
        is_final: row.get::<_, i32>(9)? != 0,
        error_code: row.get(10)?,
        error_message: row.get(11)?,
        source_device_id: row.get(12)?,
        source_device_name: row.get(13)?,
        asr_model_name: row.get(14)?,
        llm_model_name: row.get(15)?,
        edited_text: visible_history_edit(row.get(16)?, row.get(22)?),
        target_app_platform: row.get(17)?,
        target_app_key: row.get(18)?,
        target_app_name: row.get(19)?,
        has_edit_conflict: row.get::<_, i32>(20)? != 0,
        active_edit_id: row.get(21)?,
    })
}

/// Column names for the reading counters, in the order every query below
/// reads and writes them.
const TTS_COUNTER_COLUMNS: [&str; 5] = [
    "tts_read_count",
    "tts_translate_count",
    "tts_characters",
    "tts_duration_ms",
    "tts_llm_count",
];

/// Running totals for reading and translation.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TtsCounters {
    pub read_count: i64,
    pub translate_count: i64,
    #[serde(default)]
    pub summary_count: i64,
    pub characters: i64,
    pub duration_ms: i64,
    pub llm_count: i64,
}

impl TtsCounters {
    /// Read the counters starting at `offset` in a row that selected
    /// them in `TTS_COUNTER_COLUMNS` order.
    pub(crate) fn from_row(
        row: &rusqlite::Row,
        offset: usize,
        summary_count: i64,
    ) -> rusqlite::Result<Self> {
        Ok(Self {
            read_count: row.get(offset)?,
            translate_count: row.get(offset + 1)?,
            characters: row.get(offset + 2)?,
            duration_ms: row.get(offset + 3)?,
            llm_count: row.get(offset + 4)?,
            summary_count,
        })
    }

    fn clamped(self) -> Self {
        Self {
            read_count: self.read_count.max(0),
            translate_count: self.translate_count.max(0),
            summary_count: self.summary_count.max(0),
            characters: self.characters.max(0),
            duration_ms: self.duration_ms.max(0),
            llm_count: self.llm_count.max(0),
        }
    }
}

/// Usage statistics
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageStats {
    pub total_duration_ms: i64,
    pub total_characters: i64,
    pub llm_correction_count: i64,
    #[serde(default)]
    pub total_recording_count: i64,
    #[serde(default)]
    pub tts: TtsCounters,
}

impl UsageStats {
    fn from_dictation_row(row: &rusqlite::Row<'_>, tts: TtsCounters) -> rusqlite::Result<Self> {
        Ok(Self {
            total_duration_ms: row.get(0)?,
            total_characters: row.get(1)?,
            llm_correction_count: row.get(2)?,
            total_recording_count: row.get(3)?,
            tts,
        })
    }

    /// Four dictation totals followed by TTS_COUNTER_COLUMNS in SELECT order.
    /// Summary counts are stored separately and have no legacy baseline.
    pub(crate) fn from_totals_row(
        row: &rusqlite::Row<'_>,
        summaries: i64,
    ) -> rusqlite::Result<Self> {
        Self::from_dictation_row(row, TtsCounters::from_row(row, 4, summaries)?)
    }
}

pub fn insert_local_history_record_in(
    conn: &Connection,
    record: &HistoryRecord,
) -> Result<bool, StorageError> {
    let tx = conn.unchecked_transaction()?;
    let inserted = tx.execute(
        "INSERT OR IGNORE INTO history_record (
            id, timestamp, text, original_text, ai_correction_applied, llm_invoked, mode, duration_ms, audio_path, is_final, error_code, error_message, source_device_id, asr_model_name, llm_model_name, target_app_platform, target_app_key, target_app_name
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
        params![
            record.id,
            record.timestamp,
            record.text,
            record.original_text,
            record.ai_correction_applied,
            record.llm_invoked,
            record.mode,
            record.duration_ms,
            record.audio_path,
            record.is_final,
            record.error_code,
            record.error_message,
            record.source_device_id,
            record.asr_model_name,
            record.llm_model_name,
            record.target_app_platform,
            record.target_app_key,
            record.target_app_name,
        ],
    )?;

    if inserted == 1 && is_successful_dictation(&record.mode, record.error_code) {
        count_recording_conn(&tx, record)?;
        increment_local_usage_stats_for_record_conn(&tx, record)?;
    }
    tx.commit()?;
    Ok(inserted == 1)
}

/// File boundary checks are supplied by the owner of the recording directory.
pub fn delete_record_in(
    conn: &Connection,
    id: &str,
    validate: impl Fn(&str) -> Result<(), StorageError>,
) -> Result<(), StorageError> {
    let tx = conn.unchecked_transaction()?;
    audio_delete::enqueue(&tx, id, &validate)?;
    delete_history_record_in(&tx, id, true)?;
    tx.commit()?;
    if let Err(err) = audio_delete::flush(conn, validate) {
        log::warn!("History deleted, audio cleanup pending: {err}");
    }
    Ok(())
}

pub fn flush_pending_audio_deletes_in(
    conn: &Connection,
    validate: impl Fn(&str) -> Result<(), StorageError>,
) -> Result<usize, StorageError> {
    audio_delete::flush(conn, validate)
}

fn delete_history_record_in(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
    warn_on_missing: bool,
) -> Result<(), StorageError> {
    crate::storage::edits::delete_source(tx, id)?;
    crate::sync_v2::store::on_local_history_deleted_tx(tx, id, warn_on_missing)?;
    let affected = tx
        .prepare_cached("DELETE FROM history_record WHERE id = ?1")?
        .execute([id])?;
    if affected == 0 && warn_on_missing {
        log::warn!("History delete: record not found id={}", id);
    }
    Ok(())
}

pub(crate) fn check_recording_path(root: &Path, path: &str) -> Result<(), StorageError> {
    let file = Path::new(path);
    // Old Windows paths may use drive letters without the verbatim prefix
    // returned by canonicalize(). The recording itself can already be gone.
    let inside = file
        .parent()
        .is_some_and(|parent| parent == root || parent.canonicalize().is_ok_and(|p| p == root));
    if !inside || !file.is_absolute() || file.file_name().is_none() {
        return Err(StorageError::InvalidInput(
            "Recording outside data directory".into(),
        ));
    }
    for item in [root, file] {
        match item.symlink_metadata() {
            Ok(m) if is_link(&m) => {
                return Err(StorageError::InvalidInput("Linked recording path".into()));
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(StorageError::FileOpFailed(err.to_string())),
        }
    }
    Ok(())
}

#[cfg(windows)]
fn is_link(m: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    // Includes directory junctions as well as symbolic links.
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_link(m: &std::fs::Metadata) -> bool {
    m.is_symlink()
}

fn seed_device_usage_stats_if_missing_conn(
    conn: &Connection,
    device_id: &str,
    exclude_record_id: Option<&str>,
) -> Result<Option<UsageStats>, StorageError> {
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM device_usage_stats WHERE device_id = ?1 LIMIT 1",
            params![device_id],
            |row| row.get(0),
        )
        .optional()?;
    if exists.is_some() {
        return Ok(None);
    }

    let stats = conn.query_row(
        "SELECT
                COALESCE(SUM(duration_ms), 0),
                COALESCE(SUM(LENGTH(text)), 0),
                COALESCE(SUM(llm_invoked), 0),
                COUNT(*)
             FROM history_record
             WHERE error_code = ?2
               AND mode != ?3
               AND (?4 IS NULL OR id != ?4)
               AND (source_device_id = ?1 OR source_device_id IS NULL OR source_device_id = '')",
        params![
            device_id,
            HISTORY_ERROR_NONE,
            HISTORY_MODE_TRANSLATE_READ,
            exclude_record_id
        ],
        // Reading has no history rows to reconstruct its totals from.
        |row| UsageStats::from_dictation_row(row, TtsCounters::default()),
    )?;

    conn.execute(
        "INSERT INTO device_usage_stats
         (device_id, total_duration_ms, total_characters, llm_correction_count, total_recording_count, last_updated)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            device_id,
            stats.total_duration_ms.max(0),
            stats.total_characters.max(0),
            stats.llm_correction_count.max(0),
            stats.total_recording_count.max(0),
            Utc::now().to_rfc3339()
        ],
    )?;

    Ok(Some(stats))
}

/// Read only. The overview must not seed a missing device from history.
pub(crate) fn read_device_usage_stats_in(
    conn: &Connection,
    device_id: &str,
) -> Result<Option<UsageStats>, StorageError> {
    conn
        .query_row(
            "SELECT total_duration_ms, total_characters, llm_correction_count, total_recording_count,
                    tts_read_count, tts_translate_count, tts_characters, tts_duration_ms, tts_llm_count
             FROM device_usage_stats WHERE device_id = ?1",
            params![device_id],
            |row| UsageStats::from_totals_row(row, summary_count_in(conn, Some(device_id))?),
        )
        .optional()
        .map_err(StorageError::from)
}

pub fn get_local_usage_stats_conn(
    conn: &Connection,
    device_id: &str,
) -> Result<UsageStats, StorageError> {
    if let Some(stats) = read_device_usage_stats_in(conn, device_id)? {
        return Ok(stats);
    }
    Ok(seed_device_usage_stats_if_missing_conn(conn, device_id, None)?.unwrap_or_default())
}

// An expired text removes its recording too. Audio-only expiry keeps the
// transcript, except for failed dictations that can no longer be retried.
pub struct RetentionCandidate {
    id: String,
    timestamp: String,
    audio_path: Option<String>,
    error_code: Option<i32>,
    purge_row: bool,
}

pub fn retention_candidates(
    conn: &Connection,
    text_before: Option<&str>,
    audio_before: Option<&str>,
) -> Result<Vec<RetentionCandidate>, StorageError> {
    // Two disjoint ranges on the timestamp index. A disabled policy has a
    // NULL upper bound, so its range is empty.
    let mut stmt = conn.prepare_cached(
        "SELECT id, timestamp, audio_path, error_code, 1 FROM history_record
         WHERE timestamp < ?1
         UNION ALL
         SELECT id, timestamp, audio_path, error_code, error_code != ?3 FROM history_record
         WHERE timestamp < ?2 AND audio_path IS NOT NULL AND TRIM(audio_path) != ''
           AND error_code IS NOT NULL AND (?1 IS NULL OR timestamp >= ?1)",
    )?;
    let rows = stmt.query_map(
        params![text_before, audio_before, HISTORY_ERROR_NONE],
        |row| {
            Ok(RetentionCandidate {
                id: row.get(0)?,
                timestamp: row.get(1)?,
                audio_path: row.get(2)?,
                error_code: row.get(3)?,
                purge_row: row.get(4)?,
            })
        },
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn eligible_recordings<'a>(
    validate: impl Fn(&str) -> Result<(), StorageError>,
    batch: &'a [RetentionCandidate],
) -> Vec<&'a RetentionCandidate> {
    batch
        .iter()
        .filter(|row| {
            if let Some(path) = row.audio_path.as_deref().filter(|p| !p.trim().is_empty()) {
                if let Err(err) = validate(path) {
                    log::warn!("Cannot validate recording id={}: {}", row.id, err);
                    return false;
                }
                if std::path::Path::new(path).is_dir() {
                    log::warn!("Expected a recording file for id={}", row.id);
                    return false;
                }
            }
            true
        })
        .collect()
}

pub fn apply_retention_batch(
    conn: &Connection,
    rows: &[&RetentionCandidate],
    validate: impl Fn(&str) -> Result<(), StorageError>,
) -> Result<bool, StorageError> {
    let mut deleted = false;
    let tx = conn.unchecked_transaction()?;
    // Only change a matching snapshot. If a clip has since been replaced,
    // the post-commit cleanup checks for remaining references to the old path.
    {
        let mut matches = tx.prepare_cached(
            "SELECT 1 FROM history_record
             WHERE id = ?1 AND timestamp = ?2 AND audio_path IS ?3 AND error_code IS ?4",
        )?;
        let mut clear = tx.prepare_cached(
            "UPDATE history_record SET audio_path = NULL
             WHERE id = ?1 AND timestamp = ?2 AND audio_path IS ?3 AND error_code IS ?4",
        )?;
        for row in rows {
            if let Some(path) = row.audio_path.as_deref().filter(|p| !p.trim().is_empty()) {
                audio_delete::enqueue_path(&tx, path)?;
            }
            let snapshot = params![row.id, row.timestamp, row.audio_path, row.error_code];
            if !row.purge_row {
                clear.execute(snapshot)?;
            } else if matches.exists(snapshot)? {
                delete_history_record_in(&tx, &row.id, false)?;
                deleted = true;
            }
        }
    }
    tx.commit()?;
    audio_delete::flush(conn, validate)?;
    Ok(deleted)
}

fn increment_usage_stats_conn(
    conn: &Connection,
    duration_ms: i64,
    characters: i64,
    llm_invoked: bool,
) -> Result<(), StorageError> {
    let dur = duration_ms.max(0);
    let chars = characters.max(0);
    let llm = if llm_invoked { 1 } else { 0 };

    conn.execute(
        "UPDATE usage_stats
         SET total_duration_ms = total_duration_ms + ?1,
             total_characters = total_characters + ?2,
             llm_correction_count = llm_correction_count + ?3,
             last_updated = ?4
         WHERE id = 1",
        params![dur, chars, llm, Utc::now().to_rfc3339()],
    )?;

    Ok(())
}

fn increment_device_usage_stats_conn(
    conn: &Connection,
    device_id: &str,
    exclude_record_id: Option<&str>,
    duration_ms: i64,
    characters: i64,
    llm_invoked: bool,
) -> Result<(), StorageError> {
    seed_device_usage_stats_if_missing_conn(conn, device_id, exclude_record_id)?;
    let dur = duration_ms.max(0);
    let chars = characters.max(0);
    let llm = if llm_invoked { 1 } else { 0 };
    let now = Utc::now().to_rfc3339();

    conn.execute(
        "UPDATE device_usage_stats
         SET total_duration_ms = total_duration_ms + ?1,
             total_characters = total_characters + ?2,
             llm_correction_count = llm_correction_count + ?3,
             total_recording_count = total_recording_count + 1,
             last_updated = ?4
         WHERE device_id = ?5",
        params![dur, chars, llm, now, device_id],
    )?;
    Ok(())
}

// Summary counts have no legacy account baseline. Keep one absolute count
// per device in the existing key/value store so 0.22.3 can still open the
// same database. Only rows belonging to known devices contribute to totals.
pub(crate) fn summary_count_in(conn: &Connection, device: Option<&str>) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(SUM(CAST(c.value AS INTEGER)), 0)
         FROM device_usage_stats d JOIN user_config c ON c.key = 'tts.summary.' || d.device_id
         WHERE ?1 IS NULL OR d.device_id = ?1",
        params![device],
        |row| row.get(0),
    )
}

// Called inside the same transaction as the other device totals. A legacy
// peer omitting the field must not erase an already received lifetime count.
pub(crate) fn set_summary_count_in(
    conn: &Connection,
    device: &str,
    count: i64,
) -> rusqlite::Result<()> {
    if count > 0 {
        conn.execute(
            "INSERT INTO user_config(key, value) VALUES ('tts.summary.' || ?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = MAX(CAST(value AS INTEGER), ?2)",
            params![device, count],
        )?;
    }
    Ok(())
}

pub fn record_tts_usage_in(
    conn: &Connection,
    device_id: &str,
    d: &TtsCounters,
) -> Result<(), StorageError> {
    let d = d.clamped();
    let tx = conn.unchecked_transaction()?;
    // A first read must not bypass the one-time dictation backfill.
    seed_device_usage_stats_if_missing_conn(&tx, device_id, None)?;
    let now = Utc::now().to_rfc3339();
    tx.execute(
        "UPDATE usage_stats
         SET tts_read_count = tts_read_count + ?1,
             tts_translate_count = tts_translate_count + ?2,
             tts_characters = tts_characters + ?3,
             tts_duration_ms = tts_duration_ms + ?4,
             tts_llm_count = tts_llm_count + ?5,
             last_updated = ?6
         WHERE id = 1",
        params![
            d.read_count,
            d.translate_count,
            d.characters,
            d.duration_ms,
            d.llm_count,
            now
        ],
    )?;
    tx.execute(
        "UPDATE device_usage_stats
         SET tts_read_count = tts_read_count + ?1,
             tts_translate_count = tts_translate_count + ?2,
             tts_characters = tts_characters + ?3,
             tts_duration_ms = tts_duration_ms + ?4,
             tts_llm_count = tts_llm_count + ?5,
             last_updated = ?6
         WHERE device_id = ?7",
        params![
            d.read_count,
            d.translate_count,
            d.characters,
            d.duration_ms,
            d.llm_count,
            now,
            device_id,
        ],
    )?;

    if d.summary_count > 0 {
        let count = summary_count_in(&tx, Some(device_id))?;
        set_summary_count_in(&tx, device_id, count + d.summary_count)?;
    }
    crate::sync_v2::store::on_local_tts_incremented_tx(&tx, device_id)?;

    tx.commit()?;
    Ok(())
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AppUsageRange {
    Today,
    Week,
    Month,
    #[default]
    All,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AppUsageStat {
    pub platform: String,
    pub app_key: String,
    pub app_name: String,
    pub usage_count: i64,
    pub total_characters: i64,
    pub total_duration_ms: i64,
    pub llm_count: i64,
    pub last_used_at: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DailyActivityPoint {
    pub local_date: String,
    pub usage_count: i64,
    pub total_characters: i64,
    pub total_duration_ms: i64,
    pub llm_count: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DailyActivityResponse {
    pub start_date: String,
    pub end_date: String,
    pub prior_count: i64,
    pub prior_characters: i64,
    pub prior_duration_ms: i64,
    /// Lifetime usage absent from dated rows; never assign it to a chart date.
    pub undated_count: i64,
    pub undated_characters: i64,
    pub undated_duration_ms: i64,
    pub days: Vec<DailyActivityPoint>,
}

pub(crate) fn local_date_from_rfc3339(timestamp: &str) -> Option<String> {
    DateTime::parse_from_rfc3339(timestamp)
        .ok()
        .map(|dt| dt.with_timezone(&Local).format("%Y-%m-%d").to_string())
}

/// Legacy local rows can contain surrounding whitespace. Both daily
/// backfills and new history writes must use the same calendar day.
pub(crate) fn local_history_date(timestamp: &str) -> Option<String> {
    local_date_from_rfc3339(timestamp.trim())
}

pub fn get_or_create_device_id_conn(conn: &Connection) -> Result<String, StorageError> {
    if let Some(id) =
        get_user_config_value_in(conn, "sync_device_id")?.filter(|s| !s.trim().is_empty())
    {
        return Ok(id);
    }
    let id = Uuid::new_v4().to_string();
    set_user_config_value_in(conn, "sync_device_id", &id)?;
    Ok(id)
}

#[allow(clippy::too_many_arguments)]
fn upsert_daily_usage_stats_conn(
    conn: &Connection,
    device_id: &str,
    local_date: &str,
    feature_kind: &str,
    platform: &str,
    app_key: &str,
    app_name: &str,
    usage_count: i64,
    characters: i64,
    duration_ms: i64,
    llm_count: i64,
    last_used_at: &str,
) -> Result<(), StorageError> {
    conn.execute(
        "INSERT INTO daily_usage_stats (
             device_id, local_date, feature_kind, platform, app_key, app_name,
             usage_count, total_characters, total_duration_ms, llm_count, last_used_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(device_id, local_date, feature_kind, platform, app_key) DO UPDATE SET
             app_name = CASE
                 WHEN excluded.app_name != '' AND excluded.last_used_at >= daily_usage_stats.last_used_at
                     THEN excluded.app_name
                 WHEN daily_usage_stats.app_name = '' AND excluded.app_name != ''
                     THEN excluded.app_name
                 ELSE daily_usage_stats.app_name
             END,
             usage_count = daily_usage_stats.usage_count + excluded.usage_count,
             total_characters = daily_usage_stats.total_characters + excluded.total_characters,
             total_duration_ms = daily_usage_stats.total_duration_ms + excluded.total_duration_ms,
             llm_count = daily_usage_stats.llm_count + excluded.llm_count,
             last_used_at = CASE
                 WHEN excluded.last_used_at > daily_usage_stats.last_used_at
                     THEN excluded.last_used_at
                 ELSE daily_usage_stats.last_used_at
             END",
        params![
            device_id,
            local_date,
            feature_kind,
            platform,
            app_key,
            app_name,
            usage_count.max(0),
            characters.max(0),
            duration_ms.max(0),
            llm_count.max(0),
            last_used_at,
        ],
    )?;
    Ok(())
}

/// One-time backfill of `daily_usage_stats` from surviving local history rows so
/// daily activity charts reflect past usage immediately. Runs once per database.
fn migrate_daily_usage_stats(conn: &Connection) -> Result<(), StorageError> {
    let done = get_user_config_value_in(conn, DAILY_USAGE_BACKFILL_KEY)?;
    if done.as_deref() == Some("1") {
        return Ok(());
    }

    let local_device_id = get_or_create_device_id_conn(conn)?;
    let tx = conn.unchecked_transaction()?;

    {
        let mut stmt = tx
            .prepare(
                "SELECT timestamp, text, duration_ms, llm_invoked,
                        target_app_platform, target_app_key, target_app_name
                 FROM history_record
                 WHERE error_code = ?1 AND mode != ?2
                   AND (source_device_id = ?3 OR source_device_id IS NULL OR source_device_id = '')",
            )?;
        let rows = stmt.query_map(
            params![
                HISTORY_ERROR_NONE,
                HISTORY_MODE_TRANSLATE_READ,
                local_device_id
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i32>(3)? != 0,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                ))
            },
        )?;

        for row in rows {
            let (
                timestamp,
                text,
                duration_ms,
                llm_invoked,
                target_platform,
                target_key,
                target_name,
            ) = row?;

            let Some(local_date) = local_history_date(&timestamp) else {
                continue;
            };
            let app_key = target_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(UNTRACKED_APP_KEY);
            let platform = if app_key == UNTRACKED_APP_KEY {
                ""
            } else {
                target_platform.as_deref().map(str::trim).unwrap_or("")
            };
            let app_name = if app_key == UNTRACKED_APP_KEY {
                ""
            } else {
                target_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(app_key)
            };

            upsert_daily_usage_stats_conn(
                &tx,
                &local_device_id,
                &local_date,
                FEATURE_KIND_DICTATION,
                platform,
                app_key,
                app_name,
                1,
                text.chars().count() as i64,
                duration_ms,
                i64::from(llm_invoked),
                &timestamp,
            )?;
        }
    }

    set_user_config_value_in(&tx, DAILY_USAGE_BACKFILL_KEY, "1")?;
    tx.commit().map_err(StorageError::from)
}

fn increment_local_usage_stats_for_record_conn(
    conn: &Connection,
    record: &HistoryRecord,
) -> Result<(), StorageError> {
    let device_id = record
        .source_device_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            StorageError::QueryFailed("Local history is missing its device ID".into())
        })?;
    let local_date = local_history_date(&record.timestamp).ok_or_else(|| {
        StorageError::QueryFailed("Local history has an invalid timestamp".into())
    })?;
    let app_key = record
        .target_app_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(UNTRACKED_APP_KEY);
    let platform = if app_key == UNTRACKED_APP_KEY {
        ""
    } else {
        record
            .target_app_platform
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
    };
    let app_name = if app_key == UNTRACKED_APP_KEY {
        ""
    } else {
        record
            .target_app_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(app_key)
    };
    let chars = record.text.chars().count() as i64;

    increment_usage_stats_conn(conn, record.duration_ms, chars, record.llm_invoked)?;
    increment_device_usage_stats_conn(
        conn,
        device_id,
        Some(&record.id),
        record.duration_ms,
        chars,
        record.llm_invoked,
    )?;
    upsert_daily_usage_stats_conn(
        conn,
        device_id,
        &local_date,
        FEATURE_KIND_DICTATION,
        platform,
        app_key,
        app_name,
        1,
        chars,
        record.duration_ms,
        i64::from(record.llm_invoked),
        &record.timestamp,
    )?;
    crate::sync_v2::store::on_local_history_inserted_tx(conn, record, &local_date)
}
/// Commit a full form against its original knowledge snapshot.
pub fn save_settings_from_base_in(
    conn: &Connection,
    settings: &AppSettings,
    base: Option<KnowledgeFields>,
) -> Result<AppSettings, StorageError> {
    let mut settings = serde_json::to_value(settings)
        .and_then(decode_settings)
        .map_err(|e| StorageError::SerializeFailed(e.to_string()))?;
    let tx = conn.unchecked_transaction()?;
    let latest = read_settings_for_update(&tx)?;
    if settings.services.revision < latest.services.revision {
        return Err(StorageError::SerializeFailed(
            "Connections changed. Reopen settings.".into(),
        ));
    }
    let mut before = base.unwrap_or_else(|| KnowledgeFields::from(&latest));
    // A queued full UI snapshot must not overwrite a newer synced dictionary.
    if settings.dictionary_text == before.dictionary_text {
        settings.dictionary_text = latest.dictionary_text;
        before.dictionary_text.clone_from(&settings.dictionary_text);
    }
    crate::sync_v2::knowledge::capture(&tx, &before, &mut settings)?;
    write_settings_in(&tx, &settings)?;

    tx.commit()?;
    Ok(settings)
}

pub fn decode_settings(mut raw: serde_json::Value) -> serde_json::Result<AppSettings> {
    migrate_settings(&mut raw);
    let mut settings = serde_json::from_value::<AppSettings>(raw)?;
    // Ambiguous IDs must not merge two different credentials on import.
    for group in [
        settings
            .llm_custom_endpoints
            .iter()
            .map(|e| &e.id)
            .collect::<Vec<_>>(),
        settings
            .services
            .accounts
            .iter()
            .map(|a| &a.id)
            .collect::<Vec<_>>(),
    ] {
        let mut ids = std::collections::HashSet::new();
        if group
            .into_iter()
            .any(|id| id.trim().is_empty() || !ids.insert(id))
        {
            return Err(serde::de::Error::custom("Missing or duplicate service ID"));
        }
    }
    if settings.services.packed {
        settings
            .hydrate_services()
            .map_err(serde::de::Error::custom)?;
    } else {
        settings.import_services();
    }
    crate::settings::normalize_text_injection_overrides(&mut settings);
    Ok(settings)
}

/// Read [`AppSettings`] from an existing database file without opening it for
/// writing or initializing global storage. Used by CLI tools that share the
/// desktop app's stored credentials and preferences.
pub fn load_settings_from_path(path: &Path) -> Result<AppSettings, StorageError> {
    read_settings_for_update(&open_settings_read_only(path)?)
}

/// Open an existing, compatible profile for settings and cached catalogues.
pub fn open_settings_read_only(path: &Path) -> Result<Connection, StorageError> {
    let conn =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| StorageError::ConnectionFailed(e.to_string()))?;
    let version = read_user_version(&conn)?;
    if version > CURRENT_SCHEMA_VERSION {
        return Err(StorageError::ConnectionFailed(
            "Unsupported settings version".into(),
        ));
    }
    Ok(conn)
}

pub fn read_settings_from_connection(conn: &Connection) -> Result<AppSettings, StorageError> {
    match read_settings_for_update(conn) {
        Err(StorageError::SerializeFailed(e)) => {
            log::warn!("Failed to parse settings, falling back to defaults: {}", e);
            Ok(AppSettings::default())
        }
        other => other,
    }
}

/// A sync write must never replace unreadable settings (including local credentials) with defaults.
pub fn read_settings_for_update(conn: &Connection) -> Result<AppSettings, StorageError> {
    let Some(json) = get_user_config_value_in(conn, "app_settings")? else {
        let mut s = AppSettings::default();
        s.import_services();
        return Ok(s);
    };
    serde_json::from_str(&json)
        .and_then(decode_settings)
        .map_err(|e| StorageError::SerializeFailed(e.to_string()))
}

pub fn write_settings_in(conn: &Connection, settings: &AppSettings) -> Result<(), StorageError> {
    let payload = serde_json::to_string(&settings.packed_settings())
        .map_err(|e| StorageError::SerializeFailed(e.to_string()))?;
    set_user_config_value_in(conn, "app_settings", &payload)
}

/// Local anonymous update identity. Never reuse the sync device ID or sync this value.
pub fn get_or_create_updater_client_id_in(conn: &Connection) -> Result<String, StorageError> {
    const UPDATER_CLIENT_ID_KEY: &str = "updater_client_id";
    if let Some(value) = get_user_config_value_in(conn, UPDATER_CLIENT_ID_KEY)? {
        if let Ok(parsed) = Uuid::parse_str(value.trim()) {
            return Ok(parsed.to_string());
        }
    }
    let new_id = Uuid::new_v4().to_string();
    set_user_config_value_in(conn, UPDATER_CLIENT_ID_KEY, &new_id)?;
    Ok(new_id)
}

pub fn get_user_config_value_in(
    conn: &Connection,
    key: &str,
) -> Result<Option<String>, StorageError> {
    conn.query_row(
        "SELECT value FROM user_config WHERE key = ?1 LIMIT 1",
        params![key],
        |row| row.get(0),
    )
    .optional()
    .map_err(StorageError::from)
}

pub fn set_user_config_value_in(
    conn: &Connection,
    key: &str,
    value: &str,
) -> Result<(), StorageError> {
    conn.execute(
        "INSERT INTO user_config (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

/// Table, column and definition are schema constants, never user data.
/// Match SQLite's case-insensitive identifiers without hiding inspection errors.
pub fn ensure_column(
    conn: &Connection,
    table: &str,
    column: &str,
    definition: &str,
) -> Result<(), StorageError> {
    let exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2 COLLATE NOCASE)",
            [table, column],
            |row| row.get(0),
        )
        .map_err(|e| StorageError::QueryFailed(format!("Inspect {table}.{column}: {e}")))?;
    if !exists {
        conn.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"),
            [],
        )
        .map_err(|e| StorageError::QueryFailed(format!("Add {table}.{column}: {e}")))?;
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("Database not initialized")]
    NotInitialized,

    #[error("Connection failed: {0}")]
    ConnectionFailed(String),

    #[error("Query failed: {0}")]
    QueryFailed(String),

    #[error("Failed to serialize data: {0}")]
    SerializeFailed(String),

    #[error("Not found: {0}")]
    NotFound(String),

    #[error("Invalid input: {0}")]
    InvalidInput(String),

    #[error("Failed to parse stored data: {0}")]
    DeserializeFailed(String),

    #[error("File operation failed: {0}")]
    FileOpFailed(String),
}

impl From<rusqlite::Error> for StorageError {
    fn from(error: rusqlite::Error) -> Self {
        Self::QueryFailed(error.to_string())
    }
}
pub fn create_icon_schema(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS app_icon_index (
            platform TEXT NOT NULL,
            app_key TEXT NOT NULL,
            app_name TEXT NOT NULL,
            bundle_id TEXT,
            executable_path TEXT,
            app_user_model_id TEXT,
            icon_file TEXT,
            source_path TEXT,
            source_mtime_secs INTEGER,
            updated_at TEXT NOT NULL,
            last_accessed_at TEXT NOT NULL DEFAULT '',
            last_seen_at INTEGER,
            PRIMARY KEY (platform, app_key)
        );
        CREATE INDEX IF NOT EXISTS app_icon_index_name_idx
            ON app_icon_index(app_name COLLATE NOCASE);",
    )
    .map_err(|e| StorageError::QueryFailed(e.to_string()))?;
    ensure_column(
        conn,
        "app_icon_index",
        "last_accessed_at",
        "TEXT NOT NULL DEFAULT ''",
    )?;
    ensure_column(conn, "app_icon_index", "last_seen_at", "INTEGER")?;
    ensure_column(conn, "app_icon_index", "app_user_model_id", "TEXT")?;
    conn.execute(
        "UPDATE app_icon_index SET last_accessed_at = updated_at WHERE last_accessed_at = ''",
        [],
    )
    .map_err(|e| StorageError::QueryFailed(e.to_string()))?;
    Ok(())
}

#[test]
fn cleanup_after_failed_record_save_only_removes_unreferenced_audio() {
    let root = tempfile::tempdir().unwrap();
    let db = Database::open(root.path()).unwrap();
    std::fs::create_dir(db.recordings_dir()).unwrap();
    let retained = db.recordings_dir().join("saved.opus");
    let orphan = db.recordings_dir().join("unsaved.opus");
    std::fs::write(&retained, b"saved").unwrap();
    std::fs::write(&orphan, b"orphan").unwrap();
    let mut row = crate::local_asr::dictation_record("test".into(), 500, "fixture".into());
    row.audio_path = Some(retained.to_string_lossy().into_owned());
    db.persist_record(row).unwrap();
    db.discard_unreferenced_recording(retained.to_str().unwrap())
        .unwrap();
    db.discard_unreferenced_recording(orphan.to_str().unwrap())
        .unwrap();
    assert!(retained.exists() && !orphan.exists());
}

#[test]
fn rejected_history_delete_keeps_audio_and_discards_cleanup_intent() {
    let root = tempfile::tempdir().unwrap();
    let db = Database::open(root.path()).unwrap();
    std::fs::create_dir(db.recordings_dir()).unwrap();
    let file = db.recordings_dir().join("dictation.ogg");
    std::fs::write(&file, b"test").unwrap();
    let mut row = crate::local_asr::dictation_record("test".into(), 500, "fixture".into());
    row.audio_path = Some(file.to_string_lossy().into_owned());
    let id = row.id.clone();
    db.persist_record(row).unwrap();
    db.conn.execute_batch("CREATE TRIGGER deny_delete BEFORE DELETE ON history_record BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    assert!(db.delete_history_record(&id).is_err());
    assert!(db.history_record(&id).is_ok() && file.is_file());
    assert_eq!(db.flush_pending_audio_deletes().unwrap(), 0);
    db.conn.execute_batch("DROP TRIGGER deny_delete").unwrap();
    db.delete_history_record(&id).unwrap();
    assert!(!file.exists());
}

#[cfg(test)]
mod tests;
