//! Invoked once per process by scripts/test-storage-compat.mjs.
use voicex_core::{
    settings::AppSettings,
    storage::{self, Database},
    sync_v2,
};

#[path = "compat/cases.rs"]
mod cases;

#[test]
#[ignore = "requires a fresh per-scenario directory from scripts/test-storage-compat.mjs"]
fn step() {
    cases::run();
}

use sync_v2::apply_outbox_reply as reply;
fn edit(db: &Database, id: &str, text: &str, parents: Option<Vec<String>>) {
    storage::edits::set_final_text_with_parents(db.connection(), id, text, parents).unwrap();
}
fn replace_during_cleanup(db: &Database, replace: impl FnOnce()) {
    let plan = db.plan_retention(0, 1).unwrap();
    replace();
    plan.execute().unwrap();
}
fn page(db: &Database, offset: u32, query: &str) -> Vec<storage::HistoryRecord> {
    db.history_page(100, offset, query, storage::HistoryRecordType::All, None)
        .unwrap()
}
fn failed(db: &Database, id: uuid::Uuid, path: String) {
    let mut r = cases::record(db, &id.to_string(), 0);
    r.error_code = storage::HISTORY_ERROR_ASR_FAILED;
    r.error_message = Some("synthetic failure".into());
    r.text = "draft".into();
    r.audio_path = Some(path);
    r.source_device_id = None;
    assert!(db.persist_record(r).unwrap());
}

use sync_v2::device;

fn check_replay(count: usize) {
    assert_eq!(count, 0, "replayed confirmations must not be counted again");
}

fn check_failed_retention(path: &std::path::Path) {
    assert!(path.is_file(), "rollback must preserve the recording");
}
