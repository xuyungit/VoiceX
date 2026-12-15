//! Compiled only inside the archived v0.23.0 library test.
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
