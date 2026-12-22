//! The host chooses whether observed edits stay on-device or follow sync settings.
//!
//! An entry stores how a dictation's edit was obtained. Its text is the
//! dictation's own: `history_record.text` (VoiceX output) and
//! `history_record.edited_text` (final version), so the two history views
//! cannot disagree and an entry lives exactly as long as its dictation.
use crate::storage::{self, StorageError};
pub use edits::{FinalText, ListedRecord, Mode, Record, Settings, Source, cleanup};
use serde::Serialize;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use voicex_core::storage::edits;

use edits::ObservedEditScope;
use std::sync::OnceLock;

pub struct ObserverHost {
    pub scope: ObservedEditScope,
    pub changed: fn(),
    pub history_changed: fn(&str),
}
static HOST: OnceLock<ObserverHost> = OnceLock::new();
pub fn init(host: ObserverHost) -> Result<(), StorageError> {
    HOST.set(host)
        .map_err(|_| StorageError::ConnectionFailed("Observer already installed".into()))?;
    load_policy()
}
pub fn changed() {
    if let Some(host) = HOST.get() {
        (host.changed)()
    }
}
fn history_changed(id: &str) {
    if let Some(host) = HOST.get() {
        (host.history_changed)(id)
    }
}

#[derive(Default)]
struct Policy {
    settings: Settings,
    generation: u64,
}
static POLICY: Mutex<Policy> = Mutex::new(Policy {
    settings: Settings { mode: Mode::Off },
    generation: 0,
});
static SAVE_ERROR: Mutex<Option<String>> = Mutex::new(None);
// prepare() runs inside the injection resolver. Consent lookup must never wait
// for SQLite or a settings/clear operation holding POLICY.
static CAPTURE_GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
pub struct CaptureTicket(u64);

impl Policy {
    #[cfg(test)]
    fn ticket(&self) -> Option<CaptureTicket> {
        (self.settings.mode == Mode::Records).then_some(CaptureTicket(self.generation))
    }
    fn accepts(&self, ticket: CaptureTicket) -> bool {
        self.settings.mode == Mode::Records && self.generation == ticket.0
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordPage {
    pub records: Vec<ListedRecord>,
    pub save_error: Option<String>,
}

pub fn load_policy() -> Result<(), StorageError> {
    let settings = storage::with_db(edits::read_policy)?;
    let mut policy = POLICY.lock().unwrap();
    policy.settings = settings;
    policy.generation = policy.generation.wrapping_add(1);
    publish_policy(&policy);
    apply_mode(policy.settings.mode);
    drop(policy);

    Ok(())
}

fn apply_mode(mode: Mode) {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    super::diagnostics::set_enabled(mode != Mode::Off);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = mode;
}

pub fn settings() -> Settings {
    POLICY.lock().unwrap().settings.clone()
}
pub fn set_mode(mode: Mode) -> Result<Settings, StorageError> {
    let mut policy = POLICY.lock().unwrap();
    let settings = Settings { mode };
    storage::with_db(|conn| edits::save_policy(conn, &settings))?;
    policy.generation = policy.generation.wrapping_add(1);
    policy.settings = settings.clone();
    publish_policy(&policy);
    apply_mode(mode);
    drop(policy);
    changed();
    Ok(settings)
}
pub fn capture_ticket() -> Option<CaptureTicket> {
    let generation = CAPTURE_GENERATION.load(Ordering::Acquire);
    (generation != 0).then_some(CaptureTicket(generation))
}

fn publish_policy(policy: &Policy) {
    CAPTURE_GENERATION.store(
        if policy.settings.mode == Mode::Records {
            policy.generation
        } else {
            0
        },
        Ordering::Release,
    );
}

/// Sets a dictation's final text from either history view. Text equal to the
/// output VoiceX produced removes the edit; anything else becomes the manual
/// final version and its edit-history pair. New pairs are only created for
/// ordinary dictation while edit records are enabled.
pub fn set_final_text(source_id: &str, text: &str) -> Result<FinalText, StorageError> {
    set_final_text_with_parents(source_id, text, None)
}

pub fn set_final_text_with_parents(
    source_id: &str,
    text: &str,
    expected_parent_edit_ids: Option<Vec<String>>,
) -> Result<FinalText, StorageError> {
    let policy = POLICY.lock().unwrap();
    let result = storage::with_db(|conn| {
        edits::commit_final_text(
            conn,
            source_id,
            text,
            expected_parent_edit_ids,
            policy.settings.mode,
        )
    })?;
    drop(policy);
    changed();
    history_changed(source_id);
    Ok(result)
}

pub fn save(ticket: CaptureTicket, record: &Record) -> Result<(), StorageError> {
    let policy = POLICY.lock().unwrap();
    if !policy.accepts(ticket) {
        return Ok(());
    }
    let result = storage::with_db(|conn| {
        edits::save_observation(
            conn,
            record,
            HOST.get().ok_or(StorageError::NotInitialized)?.scope,
        )
    });
    match &result {
        Err(error) => *SAVE_ERROR.lock().unwrap() = Some(error.to_string()),
        Ok(true) => *SAVE_ERROR.lock().unwrap() = None,
        Ok(false) => {}
    }
    drop(policy);
    if !matches!(result, Ok(false)) {
        changed();
    }
    if matches!(result, Ok(true)) {
        history_changed(&record.record_id);
    }
    result.map(|_| ())
}

pub fn save_error() -> Option<String> {
    SAVE_ERROR.lock().unwrap().clone()
}

pub fn list(limit: u32, offset: u32) -> Result<RecordPage, StorageError> {
    let records = storage::with_db(|conn| {
        cleanup(conn)?;
        edits::list_in(conn, limit, offset)
    })?;
    Ok(RecordPage {
        records,
        save_error: save_error(),
    })
}

pub fn delete_record(id: &str, source: Option<&str>) -> Result<(), StorageError> {
    let source = storage::with_db(|conn| edits::delete_record_in(conn, id, source))?;
    changed();
    if let Some(source) = source {
        history_changed(&source);
    }
    Ok(())
}

/// Native fixtures store metadata separately from both versions of the
/// synthetic dictation, just like the history view. Never open the user DB.
#[cfg(test)]
pub(super) fn store_fixture_edit(record: &Record, original: &str) -> Record {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    voicex_core::storage::migrate_schema_with(&db, |_| Ok(())).unwrap();
    db.execute(
        "INSERT INTO history_record(id, timestamp, text, mode, duration_ms)
         VALUES (?1, ?2, ?3, 'assistant', 0)",
        rusqlite::params![record.record_id, record.timestamp, original],
    )
    .unwrap();
    assert!(edits::insert(&db, record).unwrap());
    let stored = edits::list_in(&db, 1, 0).unwrap().pop().unwrap().record;
    assert_eq!(stored.id, record.id);
    stored
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opt_in_ticket_is_revoked_by_mode_changes() {
        let mut policy = Policy::default();
        assert!(policy.ticket().is_none());
        let legacy: Settings = serde_json::from_str(r#"{"mode":"metrics_only"}"#).unwrap();
        assert_eq!(legacy.mode, Mode::Off);
        policy.settings.mode = Mode::Records;
        let ticket = policy.ticket().unwrap();
        assert!(policy.accepts(ticket));
        policy.generation += 1;
        assert!(!policy.accepts(ticket));
        policy.settings.mode = Mode::Off;
        assert!(!policy.accepts(policy.ticket().unwrap_or(ticket)));
    }
}
