//! Compiled only inside the archived Tauri library test.
use crate::sync_v2::engine::{self as device, fixture_reply as reply};
use crate::{
    commands::settings::AppSettings,
    storage::{self, StorageError},
    sync_v2,
};
use rusqlite::Connection;
use std::path::Path;
use storage::{HistoryRecord, HistoryRecordType};
mod cases;

#[test]
#[ignore]
fn step() {
    cases::run();
}

// The real-profile driver only runs this entry point inside the pinned
// Tauri test binary. Never pass a live profile to a desktop process.
#[test]
#[ignore = "scripts/rehearse-profile.py, disposable restored directory only"]
fn restored_profile() {
    use std::{env, fs};
    let dir = env::current_dir().unwrap().canonicalize().unwrap();
    cases::check_fixture(&dir);
    let db = Database::open(&dir).unwrap();
    cases::check_paths(db.connection(), &dir);
    let mut settings = db.get_settings().unwrap();
    let device = db.get_or_create_device_id().unwrap();
    db.get_local_usage_stats(&device).unwrap();
    db.get_history(50, 0).unwrap();
    let subject = || fs::read_to_string(dir.join("subject")).unwrap();
    match env::var("VX_ACTION").unwrap().as_str() {
        "toggle" => {
            settings.hud_transparent = !settings.hud_transparent;
            db.save_settings(&settings).unwrap();
        }
        "edit" => {
            // Normal startup calls records::init(AppHandle). Load the same persisted
            // policy without an app, a capture observer or a background cleanup task.
            use crate::post_edit::records;
            if let Some(raw) =
                storage::get_user_config_value_in(db.connection(), "post_edit_settings").unwrap()
            {
                let policy: records::Settings = serde_json::from_str(&raw).unwrap();
                records::set_mode(policy.mode).unwrap();
            }
            edit(&db, &subject(), "rehearsal", None);
        }
        "delete" => db.delete_history_record(&subject()).unwrap(),
        "retention" => {
            db.flush_pending_audio_deletes().unwrap();
            page(&db, 0, "");
        }
        action @ ("edited" | "deleted") => {
            let id = subject();
            let rows = db.get_history(u32::MAX, 0).unwrap();
            let row = rows.iter().find(|r| r.id == id);
            if action == "edited" {
                assert!(row.unwrap().edited_text.as_deref() == Some("rehearsal"));
            } else {
                assert!(row.is_none());
            }
        }
        "read" => {}
        _ => panic!("Unknown rehearsal action"),
    }
    db.close().unwrap();
}

// The old library owns three static connections. Use an additional connection
// for fixtures and assertions, then close all handles before handing off.
struct Database(Connection);
impl Database {
    fn open(dir: &Path) -> Result<Self, StorageError> {
        let path = dir.join("voicex.db");
        storage::init_database(&path)?;
        Ok(Self(Connection::open(path)?))
    }
    fn connection(&self) -> &Connection {
        &self.0
    }
    fn close(self) -> Result<(), StorageError> {
        self.0.close().unwrap();
        storage::close_fixture();
        Ok(())
    }
    fn get_settings(&self) -> Result<AppSettings, StorageError> {
        storage::get_settings()
    }
    fn save_settings(&self, settings: &AppSettings) -> Result<(), StorageError> {
        storage::save_settings(settings)
    }
    fn hud_visual_style(&self) -> Result<Option<String>, StorageError> {
        storage::get_user_config_value_in(&self.0, "hud_visual_style")
    }
    fn set_hud_visual_style(&self, id: &str) -> Result<(), StorageError> {
        // Seed the independent key as fixture data. This version has no HUD style UI.
        storage::set_user_config_value_in(&self.0, "hud_visual_style", id)
    }

    fn get_or_create_device_id(&self) -> Result<String, StorageError> {
        storage::get_or_create_device_id()
    }
    fn get_local_usage_stats(&self, id: &str) -> Result<storage::UsageStats, StorageError> {
        storage::get_local_usage_stats(id)
    }
    fn record_tts_usage(&self, id: &str, d: &storage::TtsCounters) -> Result<(), StorageError> {
        storage::record_tts_usage(id, d)
    }
    fn get_history(&self, limit: u32, offset: u32) -> Result<Vec<HistoryRecord>, StorageError> {
        storage::get_history(limit, offset)
    }
    fn insert_local_history_record(&self, r: &HistoryRecord) -> Result<bool, StorageError> {
        storage::insert_local_history_record(r)
    }
    fn delete_history_record(&self, id: &str) -> Result<(), StorageError> {
        storage::delete_history_record(id)
    }
    fn cleanup_history_retention(&self, text: u32, audio: u32) -> Result<(), StorageError> {
        storage::cleanup_history_retention(text, audio)
    }
    fn flush_pending_audio_deletes(&self) -> Result<usize, StorageError> {
        sync_v2::store::flush_pending_audio_deletes_in(&self.0)
    }
    fn save_settings_from_base(
        &self,
        s: &AppSettings,
        base: Option<sync_v2::knowledge::KnowledgeFields>,
    ) -> Result<AppSettings, StorageError> {
        storage::save_settings_from_base(s, base)
    }
}

fn edit(_: &Database, id: &str, text: &str, parents: Option<Vec<String>>) {
    crate::post_edit::records::set_final_text_with_parents(id, text, parents).unwrap();
}

fn replace_during_cleanup(_: &Database, replace: impl FnOnce()) {
    storage::fixture_replace(replace);
}

fn page(_: &Database, offset: u32, query: &str) -> Vec<HistoryRecord> {
    use crate::commands::history;
    let id = history::begin_history_search().unwrap();
    tauri::async_runtime::block_on(history::get_history(
        id,
        100,
        offset,
        Some(query.to_owned()),
        Some(HistoryRecordType::All),
        None,
    ))
    .unwrap()
}

fn failed(_: &Database, id: uuid::Uuid, path: String) {
    let task = crate::services::history_service::HistoryService::new()
        .persist_failed_asr(
            id,
            "assistant_raw".into(),
            Some(700),
            Some(path),
            None,
            "synthetic failure".into(),
            "draft".into(),
            None,
        )
        .unwrap();
    assert!(tauri::async_runtime::block_on(task).unwrap().unwrap());
}

// v0.23.0 counts matching reply IDs even if no pending row was removed.
// Characterize the frozen baseline separately from the durable-state assertions.
fn check_replay(count: usize) {
    assert_eq!(count, 2);
    eprintln!("KNOWN legacy callback reports 2 confirmations for 0 removed rows");
}

// Frozen v0.23.0 removed the file before the failing transaction.
fn check_failed_retention(path: &Path) {
    assert!(!path.exists());
}
