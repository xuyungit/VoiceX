//! Local, explicitly consented edit entries. Never added to the sync outbox.
//!
//! An entry stores how a dictation's edit was obtained. Its text is the
//! dictation's own: `history_record.text` (VoiceX output) and
//! `history_record.edited_text` (final version), so the two history views
//! cannot disagree and an entry lives exactly as long as its dictation.
use crate::post_edit::range::is_blank_text;
use crate::storage::{self, StorageError};
use chrono::{Duration, SecondsFormat, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
// Tombstones only need to outlive observers still running for a deleted
// entry; writes older than this are rejected so expired tombstones are safe.
const TOMBSTONE_DAYS: i64 = 30;
const SETTINGS_KEY: &str = "post_edit_settings";

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    // The retired diagnostics-only mode had no user-visible result. Reading it
    // as Off keeps a hidden observer from running behind a switch shown off.
    #[serde(alias = "metrics_only")]
    Off,
    Records,
}

/// Who produced the edited text. Manual text is the user's explicit final
/// version, so a late observation never replaces it.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    #[default]
    Observed,
    Manual,
}

const DICTATION_MODE_PREFIX: &str = "assistant";

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub mode: Mode,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub id: String,
    pub record_id: String,
    pub session_id: String,
    pub timestamp: String,
    pub last_observed_at: String,
    pub app_name: Option<String>,
    /// Filled from the dictation when listed; not part of the stored payload.
    #[serde(default)]
    pub original_text: String,
    #[serde(default)]
    pub edited_text: String,
    pub complete: bool,
    pub end_reason: String,
    pub strategy: String,
    pub range_evidence: String,
    pub insertions: Option<usize>,
    pub deletions: Option<usize>,
    pub substitutions: Option<usize>,
    pub had_intermediate_changes: bool,
    #[serde(default)]
    pub has_newer_unconfirmed_input: bool,
    #[serde(default)]
    pub stable: bool,
    #[serde(default)]
    pub composition: CompositionState,
    #[serde(default)]
    pub source: Source,
}

/// The dictation's final text after a manual edit; `None` when it is the
/// unedited VoiceX output again.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FinalText {
    pub edited_text: Option<String>,
}

fn json(error: serde_json::Error) -> StorageError {
    StorageError::QueryFailed(error.to_string())
}
fn timestamp(at: chrono::DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}
pub fn create_schema(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS post_edit_record (
            id TEXT PRIMARY KEY, source_id TEXT NOT NULL,
            timestamp TEXT NOT NULL, payload TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS post_edit_time ON post_edit_record(timestamp DESC, id DESC);
         CREATE UNIQUE INDEX IF NOT EXISTS post_edit_one_per_dictation ON post_edit_record(source_id);
         CREATE TABLE IF NOT EXISTS post_edit_deleted (
            kind TEXT NOT NULL, id TEXT NOT NULL, timestamp TEXT NOT NULL,
            PRIMARY KEY(kind, id)
         );
         CREATE TABLE IF NOT EXISTS history_edit_versions (
            edit_id TEXT PRIMARY KEY,
            record_id TEXT NOT NULL,
            space_id TEXT,
            source_device_id TEXT NOT NULL,
            edit_kind TEXT NOT NULL,
            parent_edit_ids_json TEXT NOT NULL DEFAULT '[]',
            hlc TEXT NOT NULL,
            edited_at TEXT NOT NULL,
            final_text TEXT,
            metadata_json TEXT,
            is_shared INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL
         );",
    )?;
    // `manual` lets the upsert protect a hand-edited entry from observers.
    storage::ensure_column(
        conn,
        "post_edit_record",
        "manual",
        "INTEGER NOT NULL DEFAULT 0",
    )?;
    migrate_text_to_dictations(conn)
}

/// Entries written before the text moved to the dictation carried their own
/// copy. Keep it as the dictation's final text when it edits that dictation's
/// actual output; then drop entries without an edited dictation and strip the
/// copies. Idempotent; a no-op once every entry has been migrated.
fn migrate_text_to_dictations(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch(
        "UPDATE history_record SET
            edited_text = json_extract(p.payload, '$.editedText'),
            edit_source = COALESCE(json_extract(p.payload, '$.source'), 'observed'),
            edited_at = json_extract(p.payload, '$.lastObservedAt')
         FROM post_edit_record p
         WHERE p.source_id = history_record.id
            AND history_record.edited_text IS NULL
            AND json_extract(p.payload, '$.originalText') = history_record.text
            AND json_extract(p.payload, '$.editedText') != history_record.text;
         DELETE FROM post_edit_record WHERE NOT EXISTS (
            SELECT 1 FROM history_record h
            WHERE h.id = post_edit_record.source_id AND h.edited_text IS NOT NULL
         );
         UPDATE post_edit_record SET payload = json_remove(payload, '$.originalText', '$.editedText')
         WHERE json_type(payload, '$.editedText') IS NOT NULL OR json_type(payload, '$.originalText') IS NOT NULL;",
    )
    .map_err(StorageError::from)
}

/// The stored payload: capture details only, never the text.
fn metadata(record: &Record) -> Result<String, StorageError> {
    let mut value = serde_json::to_value(record).map_err(json)?;
    if let Some(fields) = value.as_object_mut() {
        fields.remove("originalText");
        fields.remove("editedText");
    }
    serde_json::to_string(&value).map_err(json)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompositionState {
    #[default]
    Unknown,
    Inactive,
    Active,
}
pub fn set_final_text_with_parents(
    conn: &Connection,
    source_id: &str,
    text: &str,
    expected_parent_edit_ids: Option<Vec<String>>,
) -> Result<FinalText, StorageError> {
    let policy = read_policy(conn)?;
    commit_final_text(conn, source_id, text, expected_parent_edit_ids, policy.mode)
}

pub fn read_policy(conn: &Connection) -> Result<Settings, StorageError> {
    Ok(storage::get_user_config_value_in(conn, SETTINGS_KEY)?
        .map(|s| serde_json::from_str(&s).map_err(json))
        .transpose()?
        .unwrap_or_default())
}

pub fn save_policy(conn: &Connection, settings: &Settings) -> Result<(), StorageError> {
    storage::set_user_config_value_in(
        conn,
        SETTINGS_KEY,
        &serde_json::to_string(settings).map_err(json)?,
    )
}

/// Desktop hosts pass the policy held under their capture lock.
pub fn commit_final_text(
    conn: &Connection,
    source_id: &str,
    text: &str,
    expected_parent_edit_ids: Option<Vec<String>>,
    mode: Mode,
) -> Result<FinalText, StorageError> {
    if text.trim().is_empty() {
        return Err(StorageError::InvalidInput("text is empty".into()));
    }
    let records_enabled = mode == Mode::Records;
    let now = Utc::now();
    let tx = conn.unchecked_transaction()?;
    let result = apply_final_text(&tx, source_id, text, records_enabled, now)?;
    let edit_id = uuid::Uuid::new_v4().to_string();
    let edited_at = timestamp(now);
    match result.edited_text.as_deref() {
        Some(final_text) => {
            crate::sync_v2::store::on_local_edit_applied_with_parents_tx(
                &tx,
                source_id,
                &edit_id,
                voicex_sync_protocol::EditKind::Manual,
                Some(final_text),
                &edited_at,
                None,
                expected_parent_edit_ids,
            )?;
        }
        None => {
            crate::sync_v2::store::on_local_edit_applied_with_parents_tx(
                &tx,
                source_id,
                &edit_id,
                voicex_sync_protocol::EditKind::ManualRestore,
                None,
                &edited_at,
                None,
                expected_parent_edit_ids,
            )?;
        }
    }
    tx.commit()?;
    Ok(result)
}

fn apply_final_text(
    conn: &Connection,
    source_id: &str,
    text: &str,
    records_enabled: bool,
    now: chrono::DateTime<Utc>,
) -> Result<FinalText, StorageError> {
    let (output, mode, at): (String, String, String) = conn
        .query_row(
            "SELECT text, mode, timestamp FROM history_record WHERE id=?1",
            [source_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .ok_or_else(|| StorageError::NotFound(source_id.into()))?;
    let entry: Option<Record> = conn
        .query_row(
            "SELECT payload FROM post_edit_record WHERE source_id=?1",
            [source_id],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .map(|payload| serde_json::from_str(&payload).map_err(json))
        .transpose()?;
    if text == output {
        conn.execute(
            "UPDATE history_record SET edited_text=NULL, edit_source=NULL, edited_at=NULL WHERE id=?1",
            [source_id],
        )?;
        // Reverting is an explicit "no edit": the tombstone also stops an
        // observer still running for this dictation from recreating one.
        if let Some(entry) = &entry {
            delete_comparison(conn, &entry.id, Some(source_id))?;
        }
        return Ok(FinalText { edited_text: None });
    }
    let now_text = timestamp(now);
    conn.execute(
        "UPDATE history_record SET edited_text=?2, edit_source='manual', edited_at=?3 WHERE id=?1",
        params![source_id, text, now_text],
    )?;
    let edited = FinalText {
        edited_text: Some(text.to_string()),
    };
    let mut record = match entry {
        Some(record) => record,
        None if !records_enabled || !mode.starts_with(DICTATION_MODE_PREFIX) => return Ok(edited),
        None => {
            conn.execute(
                "DELETE FROM post_edit_deleted WHERE kind='source' AND id=?1",
                [source_id],
            )?;
            let at = chrono::DateTime::parse_from_rfc3339(&at)
                .map(|at| timestamp(at.with_timezone(&Utc)))
                .unwrap_or_else(|_| now_text.clone());
            Record {
                id: uuid::Uuid::new_v4().to_string(),
                record_id: source_id.into(),
                session_id: String::new(),
                timestamp: at,
                last_observed_at: now_text.clone(),
                app_name: None,
                original_text: String::new(),
                edited_text: String::new(),
                complete: true,
                end_reason: "none".into(),
                strategy: "manual".into(),
                range_evidence: "manual".into(),
                insertions: None,
                deletions: None,
                substitutions: None,
                had_intermediate_changes: false,
                has_newer_unconfirmed_input: false,
                stable: true,
                composition: CompositionState::Inactive,
                source: Source::Manual,
            }
        }
    };
    let counts = crate::post_edit::diff::analyze(&output, text).ok();
    record.source = Source::Manual;
    record.complete = true;
    record.stable = true;
    record.has_newer_unconfirmed_input = false;
    record.last_observed_at = now_text;
    record.insertions = counts.map(|c| c.insertions);
    record.deletions = counts.map(|c| c.deletions);
    record.substitutions = counts.map(|c| c.substitutions);
    conn.execute(
        "INSERT INTO post_edit_record(id,source_id,timestamp,payload,manual)
         VALUES (?1,?2,?3,?4,1)
         ON CONFLICT(source_id) DO UPDATE SET id=excluded.id, payload=excluded.payload, manual=1",
        params![
            record.id,
            record.record_id,
            record.timestamp,
            metadata(&record)?
        ],
    )?;
    Ok(edited)
}

fn delete(conn: &Connection, kind: &str, id: &str) -> Result<(), StorageError> {
    conn.prepare_cached(
        "INSERT INTO post_edit_deleted(kind,id,timestamp) VALUES (?1,?2,?3)
         ON CONFLICT(kind,id) DO UPDATE SET timestamp=excluded.timestamp",
    )?
    .execute(params![kind, id, timestamp(Utc::now())])?;
    let query = if kind == "source" {
        "DELETE FROM post_edit_record WHERE source_id=?1"
    } else {
        "DELETE FROM post_edit_record WHERE id=?1"
    };
    conn.prepare_cached(query)?.execute([id])?;
    Ok(())
}
/// Called inside the history-deletion transaction, including sync deletions.
pub fn delete_source(conn: &Connection, id: &str) -> Result<(), StorageError> {
    delete(conn, "source", id)
}
fn delete_comparison(
    conn: &Connection,
    id: &str,
    source: Option<&str>,
) -> Result<(), StorageError> {
    let stored_source: Option<String> = conn
        .query_row(
            "SELECT source_id FROM post_edit_record WHERE id=?1",
            [id],
            |row| row.get(0),
        )
        .optional()?;
    delete(conn, "record", id)?;
    // The UI also supplies the dictation ID: its displayed injection may have
    // been replaced by a newer final before the delete command reaches SQLite.
    if let Some(source) = source.or(stored_source.as_deref()) {
        delete_source(conn, source)?;
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListedRecord {
    #[serde(flatten)]
    pub record: Record,
    pub active_edit_id: Option<String>,
    pub target_app_platform: Option<String>,
    pub target_app_key: Option<String>,
}

/// Entries follow their dictation's retention (deleted with it), so only
/// tombstones expire here.
pub fn cleanup(conn: &Connection) -> Result<(), StorageError> {
    let cutoff = timestamp(Utc::now() - Duration::days(TOMBSTONE_DAYS));
    conn.execute(
        "DELETE FROM post_edit_deleted WHERE timestamp < ?1",
        [&cutoff],
    )?;
    Ok(())
}

/// Stores an observed edit and makes it the dictation's final text. Requires
/// the dictation row, with the observed text as its output, and skips
/// dictations the user already edited by hand.
pub fn insert(conn: &Connection, record: &Record) -> Result<bool, StorageError> {
    if record.source != Source::Observed
        || !record.stable
        || (record.complete && record.has_newer_unconfirmed_input)
        || record.composition == CompositionState::Active
        || record.original_text == record.edited_text
        || is_blank_text(&record.edited_text)
        || record.timestamp < timestamp(Utc::now() - Duration::days(TOMBSTONE_DAYS))
    {
        return Ok(false);
    }
    let payload = metadata(record)?;
    // A superseded injection of the same dictation typed different text; its
    // edit does not apply to the output the dictation kept.
    let count = conn.execute(
        "INSERT INTO post_edit_record(id,source_id,timestamp,payload)
         SELECT ?1,?2,?3,?4 WHERE NOT EXISTS (
            SELECT 1 FROM post_edit_deleted WHERE (kind='record' AND id=?1) OR (kind='source' AND id=?2)
         ) AND NOT EXISTS (
            SELECT 1 FROM history_edit_versions WHERE record_id=?2 AND edit_kind IN ('manual', 'manual_restore')
         ) AND EXISTS (
            SELECT 1 FROM history_record WHERE id=?2 AND text=?5
                AND (edit_source IS NULL OR edit_source='observed')
         ) ON CONFLICT(source_id) DO UPDATE SET
            id=excluded.id, timestamp=excluded.timestamp, payload=excluded.payload
            WHERE excluded.timestamp > post_edit_record.timestamp AND post_edit_record.manual = 0",
        params![record.id, record.record_id, record.timestamp, payload, record.original_text],
    )?;
    if count > 0 {
        conn.execute(
            "UPDATE history_record SET edited_text=?2, edit_source='observed', edited_at=?3 WHERE id=?1",
            params![record.record_id, record.edited_text, record.last_observed_at],
        )?;
    }
    Ok(count > 0)
}

/// Compare only for display. History and sync keep the exact final text.
fn only_spacing_or_final_period(original: &str, edited: &str) -> bool {
    let original = original.trim();
    let edited = edited.trim();
    let added_period = |before: &str, after: &str| {
        // Keep replacements and changes to runs of dots (e.g. ellipses).
        !before.ends_with(['。', '.'])
            && after
                .strip_suffix(['。', '.'])
                .is_some_and(|body| body.trim_end() == before)
    };
    original == edited || added_period(original, edited) || added_period(edited, original)
}

pub fn list_in(
    conn: &Connection,
    limit: u32,
    offset: u32,
) -> Result<Vec<ListedRecord>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT p.payload, h.text, h.edited_text, h.target_app_platform, h.target_app_key,
                h.active_edit_id, p.manual OR h.edit_source IS 'manual'
         FROM post_edit_record p
         JOIN history_record h ON h.id = p.source_id
         WHERE h.edited_text IS NOT NULL
         ORDER BY p.timestamp DESC, p.id DESC",
    )?;
    // Offsets count visible comparisons. Stream in index order and decode only
    // the requested page so hidden rows cannot truncate or repeat a page.
    let limit = limit.clamp(1, 100) as usize;
    let mut skip = offset;
    let mut page = Vec::with_capacity(limit);
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let text = |i: usize| -> rusqlite::Result<&str> { Ok(row.get_ref(i)?.as_str()?) };
        let (original, edited) = (text(1)?, text(2)?);
        let manual: bool = row.get(6)?;
        if !manual && (is_blank_text(edited) || only_spacing_or_final_period(original, edited)) {
            continue;
        }
        if skip > 0 {
            skip -= 1;
            continue;
        }
        let mut record: Record = serde_json::from_str(text(0)?).map_err(json)?;
        record.original_text = original.to_owned();
        record.edited_text = edited.to_owned();
        page.push(ListedRecord {
            record,
            target_app_platform: row.get(3)?,
            target_app_key: row.get(4)?,
            active_edit_id: row.get(5)?,
        });
        if page.len() == limit {
            break;
        }
    }
    Ok(page)
}

fn discard_edit(
    conn: &Connection,
    id: &str,
    source: Option<&str>,
) -> Result<Option<String>, StorageError> {
    let source = match source {
        Some(source) => Some(source.to_string()),
        None => conn
            .query_row(
                "SELECT source_id FROM post_edit_record WHERE id=?1",
                [id],
                |row| row.get(0),
            )
            .optional()?,
    };
    if let Some(source) = &source {
        conn.execute(
            "UPDATE history_record SET edited_text=NULL, edit_source=NULL, edited_at=NULL WHERE id=?1",
            [source],
        )?;
    }
    delete_comparison(conn, id, source.as_deref())?;
    Ok(source)
}

/// The isolated Lab keeps observed edits local. The original host uses
/// the active space's sharing scope. Both persist the same edit version.
#[derive(Clone, Copy)]
pub enum ObservedEditScope {
    DeviceOnly,
    FollowSyncSettings,
}

pub fn save_observation(
    conn: &Connection,
    record: &Record,
    scope: ObservedEditScope,
) -> Result<bool, StorageError> {
    use crate::sync_v2::store::{on_device_edit_tx, on_local_edit_applied_tx};
    let on_observed_edit_tx = match scope {
        ObservedEditScope::DeviceOnly => on_device_edit_tx,
        ObservedEditScope::FollowSyncSettings => on_local_edit_applied_tx,
    };
    let tx = conn.unchecked_transaction()?;
    cleanup(&tx)?;
    let inserted = insert(&tx, record)?;
    if inserted {
        let meta = crate::sync_v2::payloads::EditMetadataPayload {
            complete: record.complete,
            end_reason: Some(record.end_reason.clone()),
            insertions: record.insertions,
            deletions: record.deletions,
            substitutions: record.substitutions,
        };
        on_observed_edit_tx(
            &tx,
            &record.record_id,
            &record.id,
            voicex_sync_protocol::EditKind::Observed,
            Some(&record.edited_text),
            &record.last_observed_at,
            Some(meta),
        )?;
    }
    tx.commit()?;
    Ok(inserted)
}

pub fn delete_record_in(
    conn: &Connection,
    id: &str,
    source: Option<&str>,
) -> Result<Option<String>, StorageError> {
    let tx = conn.unchecked_transaction()?;
    let source = discard_edit(&tx, id, source)?;
    if let Some(ref source_id) = source {
        let edit_id = uuid::Uuid::new_v4().to_string();
        let edited_at = timestamp(Utc::now());
        crate::sync_v2::store::on_local_edit_applied_tx(
            &tx,
            source_id,
            &edit_id,
            voicex_sync_protocol::EditKind::ManualRestore,
            None,
            &edited_at,
            None,
        )?;
    }
    tx.commit()?;
    Ok(source)
}

#[cfg(test)]
mod tests;
