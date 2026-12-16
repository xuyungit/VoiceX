//! Compiled only inside the archived Tauri library test.
use crate::{
    commands::history,
    storage::{self, HistoryRecordType},
};
use rusqlite::Connection;
use std::{env, fs, path::Path};

fn strings(c: &Connection, query: &str) -> Vec<String> {
    c.prepare(query)
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn check_fixture(dir: &Path) {
    assert!(dir.parent() == Some(&env::temp_dir().canonicalize().unwrap()));
    assert!(dir
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .starts_with("vx11-"));
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        assert!(!entry.file_type().unwrap().is_symlink());
        assert!(entry.path().canonicalize().unwrap() == entry.path());
    }
    assert!(fs::read_to_string(dir.join("fixture")).unwrap() == env::var("VX_FIXTURE").unwrap());
}

fn check_paths(c: &Connection, dir: &Path) {
    let root = dir.join("recordings");
    let paths = strings(
        c,
        "SELECT audio_path FROM history_record WHERE audio_path IS NOT NULL
       UNION SELECT path FROM sync_pending_audio_deletes",
    );
    for path in paths {
        let p = Path::new(&path);
        assert!(p.is_absolute() && p.parent().unwrap().canonicalize().unwrap() == root);
        let expected = root.join(p.file_name().unwrap());
        if p.try_exists().unwrap() {
            assert!(p.canonicalize().unwrap() == expected);
        }
        assert!(!p.is_symlink());
    }
}

// The real-profile driver only runs this entry point inside the pinned
// Tauri test binary. Never pass a live profile to a desktop process.
#[test]
#[ignore = "scripts/rehearse-profile.py, disposable restored directory only"]
fn restored_profile() {
    let dir = env::current_dir().unwrap().canonicalize().unwrap();
    check_fixture(&dir);
    let path = dir.join("voicex.db");
    storage::init_database(&path).unwrap();
    let db = Connection::open(path).unwrap();
    check_paths(&db, &dir);
    let mut settings = storage::get_settings().unwrap();
    let device = storage::get_or_create_device_id().unwrap();
    storage::get_local_usage_stats(&device).unwrap();
    storage::get_history(50, 0).unwrap();
    let subject = || fs::read_to_string(dir.join("subject")).unwrap();
    match env::var("VX_ACTION").unwrap().as_str() {
        "toggle" => {
            settings.hud_transparent = !settings.hud_transparent;
            storage::save_settings(&settings).unwrap();
        }
        "edit" => {
            // Normal startup calls records::init(AppHandle). Load the same persisted
            // policy without an app, a capture observer or a background cleanup task.
            use crate::post_edit::records;
            if let Some(raw) = storage::get_user_config_value_in(&db, "post_edit_settings").unwrap()
            {
                let policy: records::Settings = serde_json::from_str(&raw).unwrap();
                records::set_mode(policy.mode).unwrap();
            }
            records::set_final_text_with_parents(&subject(), "rehearsal", None).unwrap();
        }
        "delete" => storage::delete_history_record(&subject()).unwrap(),
        "retention" => {
            crate::sync_v2::store::flush_pending_audio_deletes_in(&db).unwrap();
            let id = history::begin_history_search().unwrap();
            tauri::async_runtime::block_on(history::get_history(
                id,
                100,
                0,
                Some(String::new()),
                Some(HistoryRecordType::All),
                None,
            ))
            .unwrap();
        }
        action @ ("edited" | "deleted") => {
            let id = subject();
            let rows = storage::get_history(u32::MAX, 0).unwrap();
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
    storage::close_fixture();
}
