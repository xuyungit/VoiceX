use super::{
    device, edit, failed, page, replace_during_cleanup, reply,
    storage::{self, HistoryRecord},
    sync_v2::{credentials::*, knowledge, payloads::*, store},
    AppSettings, Database,
};
use chrono::{Duration, Utc};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    env, fs,
    path::{Path, PathBuf},
};
use voicex_sync_protocol::{
    EnvelopeResult, EnvelopeStatus, EnvelopeSubmission, PushEnvelopesResponse, SyncDomain,
};

const SPACE: &str = "lab-space";
const DEVICE: &str = "synthetic-device";
const OLD_TABLES: &str = "SELECT count(*) FROM sqlite_master WHERE type='table'
    AND name IN ('sync_state','sync_server_state','sync_outbox')";

fn number(c: &Connection, query: &str) -> i64 {
    c.query_row(query, [], |r| r.get(0)).unwrap()
}
fn strings(c: &Connection, query: &str) -> Vec<String> {
    c.prepare(query)
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}
fn transaction(c: &Connection, f: impl FnOnce(&Connection)) {
    let tx = c.unchecked_transaction().unwrap();
    f(&tx);
    tx.commit().unwrap();
}

pub(super) fn check_fixture(dir: &Path) {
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

pub(super) fn check_paths(c: &Connection, dir: &Path) {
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

// Compare logical state, including random operation IDs and counters, across
// every process boundary. Only synthetic fixture files ever contain payloads.
fn snapshot(c: &Connection) -> Vec<Vec<String>> {
    [
        "SELECT json_array(op_id,space_id,domain,op_type,record_id,payload_json,attempt_count,last_error) FROM sync_outbox_ops ORDER BY op_id",
        "SELECT json_array(space_id,device_id,shard_key,local_revision,acked_revision,remote_revision) FROM sync_stats_shards ORDER BY 1",
        "SELECT json_array(space_id,device_id,account_id,server_url,scope_history,scope_edits,stats_cursor,history_cursor,edits_cursor,scope_version,acked_scope_version,last_hlc) FROM sync_spaces ORDER BY 1",
        "SELECT json_array(space,domain,enabled,cursor) FROM knowledge_scope ORDER BY 1",
        "SELECT json_array(space,domain,item,id) FROM knowledge_parents ORDER BY 1",
        "SELECT json_array(space,domain,item,id,value) FROM knowledge_versions ORDER BY 1",
        "SELECT json_array(record_id,edit_id,parent_edit_ids_json,final_text) FROM history_edit_versions ORDER BY 1",
        "SELECT json_array(id,text,error_code,source_device_id,edited_text,active_edit_id,audio_path) FROM history_record ORDER BY 1",
        "SELECT json_array(device_id,total_recording_count,total_duration_ms,total_characters) FROM device_usage_stats ORDER BY 1",
        "SELECT path FROM sync_pending_audio_deletes ORDER BY path"
    ].iter().map(|sql|strings(c,sql)).collect()
}

fn check_snapshot(conn: &Connection) {
    let saved: Vec<Vec<String>> = serde_json::from_slice(&fs::read("state.json").unwrap()).unwrap();
    let current = snapshot(conn);
    assert_eq!(current.len(), saved.len());
    for (index, (now, prior)) in current.iter().zip(saved).enumerate() {
        assert!(
            now == &prior,
            "logical state changed on reopen, query {index}"
        );
    }
}

pub fn run() {
    // Normal cargo test builds this ignored test without a runner fingerprint.
    let Some(build) = option_env!("VX_COMPAT_BUILD") else {
        panic!("build with the compatibility runner");
    };
    // An assertion/serde error may contain the entire settings document.
    // The runner reports the client and action, keep only the source location.
    std::panic::set_hook(Box::new(|info| {
        if let Some(at) = info.location() {
            eprintln!("check failed at {at}");
        }
    }));
    let dir = env::current_dir().unwrap().canonicalize().unwrap();
    check_fixture(&dir);
    let action = env::var("VX_ACTION").unwrap();
    let (scenario, step) = action.split_once('/').unwrap();
    let fresh = step == "seed";
    assert_eq!(!dir.join("voicex.db").exists(), fresh);
    if fresh {
        fs::create_dir("recordings").unwrap();
    }
    if scenario == "future" && !fresh {
        assert!(
            matches!(Database::open(&dir),Err(storage::StorageError::ConnectionFailed(e)) if e.contains("newer"))
        );
        let conn = Connection::open(dir.join("voicex.db")).unwrap();
        assert_eq!(number(&conn, "PRAGMA user_version"), 2);
        assert!(raw(&conn) == "protected");
        conn.close().unwrap();
    } else {
        let db = Database::open(&dir).unwrap();
        let conn = db.connection();
        assert!(conn.is_autocommit());
        assert_eq!(number(conn, "PRAGMA user_version"), 1);
        check_paths(conn, &dir);
        if fresh {
            assert_eq!(number(conn, OLD_TABLES), 0);
            conn.execute(
                "INSERT OR REPLACE INTO user_config(key,value) VALUES ('sync_device_id',?)",
                [DEVICE],
            )
            .unwrap();
        }
        assert!(db.get_or_create_device_id().unwrap() == DEVICE);
        let identity =
            device::reconcile_startup_device_identity_in(conn, &dir, "synthetic-machine").unwrap();
        if !fresh {
            // Startup, too, must preserve the prior client's pending work.
            check_snapshot(conn);
        }
        assert!(
            identity.device_id == DEVICE
                && !identity.rotated_for_new_install
                && identity.existed_on_disk != fresh
        );
        match scenario {
            "settings" => settings(&db, step),
            "migration" | "corrupt" | "unknown-enum" | "future" => {
                invalid_or_legacy(&db, scenario, step)
            }
            "knowledge" => knowledge_case(&db, step),
            "history" => history(&db, step),
            "scope" => scope(&db, step),
            "batch" => batch(&db, step),
            "retention" | "replace" | "pending" | "retry" => audio_case(&db, scenario, step),
            _ => panic!("unknown scenario"),
        }
        assert!(conn.is_autocommit());
        let status =
            device::get_status_snapshot_in(conn, &CredentialStore::in_data_dir(&dir), DEVICE)
                .unwrap();
        assert!(status.device_id == DEVICE);
        assert_eq!(status.configured, status.has_credentials);
        if status.configured {
            space(conn);
        }
        assert_eq!(status.pending_ops_count as usize, ops(conn).len());
        assert_eq!(
            status.pending_stats_count,
            number(
                conn,
                "SELECT COUNT(*) FROM sync_stats_shards WHERE local_revision>acked_revision"
            )
        );
        check_paths(conn, &dir);
        fs::write("state.json", serde_json::to_vec(&snapshot(conn)).unwrap()).unwrap();
        db.close().unwrap();
    }
    println!("completed {action} {build}");
}
fn raw(c: &Connection) -> String {
    c.query_row(
        "SELECT value FROM user_config WHERE key='app_settings'",
        [],
        |r| r.get(0),
    )
    .unwrap()
}
fn settings(db: &Database, step: &str) {
    let c = db.connection();
    let mut s = db.get_settings().unwrap();
    if step == "seed" {
        fs::write("defaults.json", serde_json::to_vec(&s).unwrap()).unwrap();
        assert!(db.hud_visual_style().unwrap().is_none());
        db.set_hud_visual_style("future-style").unwrap();
        s.asr_provider_type = "qwen".into();
        s.qwen_asr_api_key = "synthetic-key".into();
        s.qwen_asr_vocabulary_id = "unknown-vocabulary".into();
        s.llm_openai_model = "unknown-local-model".into();
        s.hotkey_config = Some("83|2304|0".into());
        s.dictionary_text = "合成词".into();
        s.llm_provider_type = "custom".into();
        s.llm_active_custom_endpoint_id = "lab".into();
        s.tts_llm_provider_key = "openai".into();
        s.tts_translate_source_language = "zh-TW".into();
        s.volc_tts_resource_id = "synthetic-pool".into();
        s.llm_custom_endpoints=serde_json::from_value(json!([{
            "id":"lab","name":"Lab","baseUrl":"https://test.invalid/v1","apiKey":"test-only",
            "model":"private-deployment","apiMode":"responses","extraBody":"{}","reasoningEffort":"future"
        }])).unwrap();
        s.replacement_rules = serde_json::from_value(json!([{
            "id":"r","keyword":"vx","replacement":"VoiceX","matchMode":"exact","enabled":true
        }]))
        .unwrap();
        s.llm_prompt_template = "合成提示".into();
    } else {
        let defaults: Value = serde_json::from_slice(&fs::read("defaults.json").unwrap()).unwrap();
        assert!(defaults == serde_json::to_value(AppSettings::default()).unwrap());
        // Check the complete stored document, including fields untouched by the test.
        let expected: Value =
            serde_json::from_str(&fs::read_to_string("expected.json").unwrap()).unwrap();
        assert!(serde_json::to_value(&s).unwrap() == expected);
        assert!(serde_json::from_str::<Value>(&raw(c)).unwrap() == expected);
        assert!(db.hud_visual_style().unwrap().as_deref() == Some("future-style"));
        match step {
            "resave" => {
                assert_eq!(s.tts_llm_provider_key, "openai");
                assert_eq!(s.llm_provider_type, "custom");
                assert_eq!(s.tts_translate_source_language, "zh-TW");
                assert_eq!(s.volc_tts_resource_id, "synthetic-pool");
                s.ui_theme = "dark".into();
            }
            "update" => {
                assert!(s.ui_theme == "dark");
                assert_eq!(s.tts_llm_provider_key, "openai");
                s.ui_language = "en-US".into();
                s.llm_provider_type = "openai".into();
                s.tts_llm_provider_key = "custom:lab".into();
                s.tts_translate_source_language = "auto".into();
                s.volc_tts_resource_id = "updated-pool".into();
            }
            "verify" => {
                assert!(s.ui_language == "en-US");
                assert_eq!(s.llm_provider_type, "openai");
                assert_eq!(s.tts_llm_provider_key, "custom:lab");
                assert_eq!(s.tts_translate_source_language, "auto");
                assert_eq!(s.volc_tts_resource_id, "updated-pool");
                return;
            }
            _ => panic!(),
        }
    }
    db.save_settings(&s).unwrap();
    let expected = serde_json::to_value(&s).unwrap();
    assert!(expected.get("hudVisualStyle").is_none());
    assert!(serde_json::from_str::<Value>(&raw(c)).unwrap() == expected);
    fs::write("expected.json", serde_json::to_vec(&expected).unwrap()).unwrap();
}

fn invalid_or_legacy(db: &Database, scenario: &str, step: &str) {
    let c = db.connection();
    let input = match scenario {
        "corrupt" => "{",
        "unknown-enum" => r#"{"volcTtsModel":"unknown","qwenAsrApiKey":"test"}"#,
        "migration" => {
            r#"{"unknownFutureSetting":42,"hotkeyConfig":"50|2304|0","asrProviderType":"gemini-live","llmCustomApiKey":"test","llmCustomBaseUrl":"https://legacy.invalid","llmCustomModel":"unknown"}"#
        }
        "future" => "protected",
        _ => panic!(),
    };
    if step == "seed" {
        c.execute(
            "INSERT INTO user_config(key,value) VALUES('app_settings',?)",
            [input],
        )
        .unwrap();
        if scenario == "future" {
            c.execute_batch("PRAGMA user_version=2").unwrap();
        }
    } else if scenario == "migration" {
        let s = db.get_settings().unwrap();
        assert!(s.hotkey_config.as_deref() == Some("306|2304|0"));
        assert!(s.asr_provider_type == "gemini" && s.gemini_recognition_mode == "realtime");
        assert_eq!(s.hotkey_defaults_version, 1);
        assert_eq!(s.model_defaults_version, 1);
        let endpoint = &s.llm_custom_endpoints[0];
        assert!(
            endpoint.api_key == "test"
                && endpoint.model == "unknown"
                && endpoint.id == s.llm_active_custom_endpoint_id
        );
        if step != "convert" {
            assert!(fs::read_to_string("endpoint").unwrap() == endpoint.id);
        }
        db.save_settings(&s).unwrap();
        fs::write("endpoint", &endpoint.id).unwrap();
        assert!(!raw(c).contains("unknownFutureSetting"));
    } else {
        assert!(raw(c) == input);
        // Even a caller that falls back to defaults must not overwrite the blob.
        let candidate = db.get_settings().unwrap_or_default();
        assert!(db.save_settings(&candidate).is_err());
        assert!(raw(c) == input);
    }
}

fn pair(c: &Connection) {
    transaction(c, |tx| {
        store::upsert_sync_space_tx(
            tx,
            SPACE,
            "selfhost",
            "https://sync.invalid",
            "lab-server",
            "test-account",
            DEVICE,
            true,
            true,
            Some("tag"),
            true,
        )
        .unwrap();
        tx.execute_batch(
            "UPDATE sync_spaces SET stats_cursor=17,history_cursor=23,edits_cursor=29;",
        )
        .unwrap();
    });
    CredentialStore::in_data_dir(Path::new("."))
        .save(SPACE, &credentials())
        .unwrap();
}
fn credentials() -> SpaceCredentials {
    SpaceCredentials {
        device_token: "synthetic-token".into(),
        recovery_key: "synthetic-recovery".into(),
    }
}
fn space(c: &Connection) -> store::SyncSpaceRecord {
    let s = store::active_space_in(c).unwrap().unwrap();
    assert!(
        s.space_id == SPACE
            && s.device_id == DEVICE
            && s.account_id == "test-account"
            && s.server_url == "https://sync.invalid"
    );
    assert_eq!(
        (s.stats_cursor, s.history_cursor, s.edits_cursor),
        (17, 23, 29)
    );
    assert!(
        CredentialStore::in_data_dir(Path::new("."))
            .get(SPACE)
            .unwrap()
            == Some(credentials())
    );
    s
}

fn knowledge_case(db: &Database, step: &str) {
    use knowledge::{Change, Item, KnowledgeFields};
    let c = db.connection();
    let d = SyncDomain::Prompts;
    let mut s = db.get_settings().unwrap();
    match step {
        "seed" => {
            pair(c);
            transaction(c, |tx| {
                for domain in SyncDomain::KNOWLEDGE {
                    knowledge::set_enabled(tx, SPACE, domain, true).unwrap();
                }
            });
            s.dictionary_text = "first".into();
            s.llm_prompt_template = "prompt-a".into();
            s.replacement_rules=serde_json::from_value(json!([{"id":"1","keyword":"a","replacement":"b","matchMode":"exact","enabled":true}])).unwrap();
            s.qwen_asr_api_key = "synthetic-only".into();
            db.save_settings(&s).unwrap();
            assert_eq!(
                number(
                    c,
                    "SELECT count(*) FROM sync_outbox_ops WHERE op_type='knowledge.change'"
                ),
                3
            );
        }
        "branch" => {
            let base = KnowledgeFields::from(&s);
            let parent = strings(
                c,
                "SELECT id FROM knowledge_versions WHERE item='assistant'",
            );
            assert_eq!(parent.len(), 1);
            s.llm_prompt_template = "prompt-b".into();
            db.save_settings_from_base(&s, Some(base)).unwrap();
            assert!(
                strings(c, "SELECT id FROM knowledge_parents WHERE item='assistant'") == parent
            );
            transaction(c, |tx| {
                knowledge::apply(
                    tx,
                    SPACE,
                    d,
                    "sibling",
                    &Change {
                        key: "assistant".into(),
                        value: Some(Item::Prompt("prompt-c".into())),
                        parents: parent,
                    },
                )
                .unwrap()
            });
            assert_eq!(knowledge::status(c).unwrap().conflicts.len(), 1);
        }
        "resolve" => {
            let status = knowledge::status(c).unwrap();
            assert_eq!(status.conflicts.len(), 1);
            let versions = &status.conflicts[0].versions;
            assert_eq!(versions.len(), 2);
            assert!(knowledge::resolve(
                c,
                SPACE,
                d,
                "assistant".into(),
                "sibling",
                vec!["sibling".into()]
            )
            .is_err());
            transaction(c, |tx| {
                knowledge::resolve(
                    tx,
                    SPACE,
                    d,
                    "assistant".into(),
                    "sibling",
                    versions.iter().map(|v| v.id.clone()).collect(),
                )
                .unwrap()
            });
            db.save_settings(&s).unwrap();
        }
        "verify" => {
            assert!(
                s.llm_prompt_template == "prompt-c"
                    && s.dictionary_text == "first"
                    && s.replacement_rules.len() == 1
            );
            assert!(knowledge::status(c).unwrap().conflicts.is_empty());
            assert_eq!(
                number(
                    c,
                    "SELECT count(*) FROM knowledge_parents WHERE item='assistant'"
                ),
                3
            );
            assert_eq!(number(c, "SELECT count(*) FROM sync_outbox_ops"), 5);
        }
        _ => panic!(),
    }
    assert_eq!(space(c).scope_version, 4);
    assert_eq!(
        number(
            c,
            "SELECT count(*) FROM sync_outbox_ops WHERE payload_json LIKE '%synthetic-only%'"
        ),
        0
    );
}

pub(super) fn record(db: &Database, id: &str, age: i64) -> HistoryRecord {
    HistoryRecord {
        id: id.into(),
        timestamp: (Utc::now() - Duration::days(age)).to_rfc3339(),
        text: "甲乙".into(),
        original_text: Some("甲".into()),
        ai_correction_applied: true,
        llm_invoked: true,
        mode: "assistant_raw".into(),
        duration_ms: 700,
        audio_path: None,
        is_final: true,
        error_code: 0,
        error_message: None,
        source_device_id: Some(db.get_or_create_device_id().unwrap()),
        source_device_name: None,
        asr_model_name: Some("asr-test".into()),
        llm_model_name: Some("llm-test".into()),
        edited_text: None,
        target_app_platform: Some("test".into()),
        target_app_key: Some("lab.editor".into()),
        target_app_name: Some("Editor".into()),
        has_edit_conflict: false,
        active_edit_id: None,
    }
}
fn row(db: &Database, id: &str) -> Option<HistoryRecord> {
    db.get_history(100, 0)
        .unwrap()
        .into_iter()
        .find(|r| r.id == id)
}
fn stats(db: &Database, n: i64) {
    use storage::AppUsageRange::All;
    use store::OverviewScope::Local;
    let c = db.connection();
    let today = chrono::Local::now().date_naive();
    let usage = db.get_local_usage_stats(DEVICE).unwrap();
    assert_eq!(
        (
            usage.total_recording_count,
            usage.total_duration_ms,
            usage.total_characters,
            usage.llm_correction_count
        ),
        (n, n * 700, n * 2, n)
    );
    assert_eq!(
        store::get_overview_usage_stats_in(c, DEVICE, store::OverviewScope::All)
            .unwrap()
            .total_recording_count,
        n
    );
    let shard = store::build_local_totals_shard_in(c, DEVICE, 1).unwrap();
    assert_eq!(shard.dictation.recording_count, n);
    assert_eq!(shard.dictation.ai_correction_count, n);
    let apps = store::get_app_usage_stats_scoped_in(c, DEVICE, Local, All, today).unwrap();
    assert_eq!(apps.len(), 1);
    assert!(apps[0].app_key == "lab.editor" && apps[0].app_name == "Editor");
    assert_eq!(
        (
            apps[0].usage_count,
            apps[0].llm_count,
            apps[0].total_characters
        ),
        (n, n, n * 2)
    );
    let models = store::get_model_usage_stats_scoped_in(c, DEVICE, Local, All, today).unwrap();
    assert_eq!(models.total_dictations, n);
    for (items, name) in [
        (&models.asr_models, "asr-test"),
        (&models.llm_models, "llm-test"),
    ] {
        assert_eq!(items.len(), 1);
        assert!(items[0].model_name == name);
        assert_eq!(
            (items[0].usage_count, items[0].total_duration_ms),
            (n, 700 * n)
        );
    }
}
fn ops(c: &Connection) -> Vec<String> {
    strings(c, "SELECT op_id FROM sync_outbox_ops ORDER BY op_id")
}
fn revisions(c: &Connection, dictations: i64, reads: i64) {
    assert_eq!(
        number(
            c,
            "SELECT local_revision FROM sync_stats_shards WHERE shard_key='totals'"
        ),
        dictations + reads
    );
    assert_eq!(
        number(
            c,
            "SELECT sum(local_revision) FROM sync_stats_shards WHERE shard_key LIKE 'daily:%'"
        ),
        dictations
    );
    assert_eq!(
        number(c, "SELECT sum(acked_revision) FROM sync_stats_shards"),
        0
    );
}
fn history(db: &Database, step: &str) {
    let c = db.connection();
    match step {
        "seed" => {
            pair(c);
            c.execute_batch("CREATE TRIGGER reject_op BEFORE INSERT ON sync_outbox_ops BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
            assert!(db
                .insert_local_history_record(&record(db, "entry", 0))
                .is_err());
            for table in [
                "counted_recordings",
                "history_record",
                "daily_usage_stats",
                "daily_model_usage_stats",
                "sync_stats_shards",
                "sync_outbox_ops",
            ] {
                assert_eq!(number(c, &format!("SELECT count(*) FROM {table}")), 0);
            }
            assert_eq!(
                number(c, "SELECT total_recording_count FROM usage_stats"),
                0
            );
            c.execute_batch("DROP TRIGGER reject_op").unwrap();
        }
        "retry" => {
            assert!(db
                .insert_local_history_record(&record(db, "entry", 0))
                .unwrap());
            let mut other = record(db, "read", 0);
            other.mode = "translate_read".into();
            db.insert_local_history_record(&other).unwrap();
            db.record_tts_usage(
                DEVICE,
                &storage::TtsCounters {
                    translate_count: 1,
                    characters: 4,
                    ..Default::default()
                },
            )
            .unwrap();
            edit(db, "entry", "first", None);
            assert_eq!(ops(c).len(), 2);
        }
        "branch" => {
            let mut duplicate = record(db, "entry", 0);
            duplicate.text = "different".into();
            assert!(!db.insert_local_history_record(&duplicate).unwrap());
            let original = row(db, "entry").unwrap();
            assert!(original.text == "甲乙" && original.edited_text.as_deref() == Some("first"));
            assert!(original.source_device_id.as_deref() == Some(DEVICE));
            let parent = vec![original.active_edit_id.unwrap()];
            edit(db, "entry", "left", Some(parent.clone()));
            edit(db, "entry", "right", Some(parent));
            assert!(row(db, "entry").unwrap().has_edit_conflict);
        }
        "merge" => {
            let r = row(db, "entry").unwrap();
            let mut alternatives = store::list_edit_conflict_alternatives_in(c, "entry").unwrap();
            assert_eq!(alternatives.len(), 1);
            let other = alternatives.pop().unwrap();
            assert!(r.has_edit_conflict && other.final_text != r.edited_text);
            edit(
                db,
                "entry",
                "merged",
                Some(vec![r.active_edit_id.unwrap(), other.edit_id]),
            );
            assert_eq!(number(c,"SELECT count(*) FROM history_edit_versions WHERE json_array_length(parent_edit_ids_json)=2"),1);
        }
        "delete" => {
            let r = row(db, "entry").unwrap();
            assert!(!r.has_edit_conflict && r.edited_text.as_deref() == Some("merged"));
            assert_eq!(ops(c).len(), 5);
            db.delete_history_record("entry").unwrap();
        }
        "verify" => {
            assert!(row(db, "entry").is_none() && row(db, "read").is_some());
            assert_eq!(ops(c), ["delete:entry"]);
            assert_eq!(number(c, "SELECT count(*) FROM history_edit_versions"), 0);
            assert_eq!(number(c, "SELECT count(*) FROM history_tombstones"), 1);
        }
        _ => panic!(),
    }
    space(c);
    if step != "seed" {
        stats(db, 1);
        revisions(c, 1, 1);
        assert_eq!(
            db.get_local_usage_stats(DEVICE)
                .unwrap()
                .tts
                .translate_count,
            1
        );
    }
}
fn scope(db: &Database, step: &str) {
    let c = db.connection();
    match step {
        "seed" => {
            db.insert_local_history_record(&record(db, "local", 0))
                .unwrap();
            assert!(store::active_space_in(c).unwrap().is_none());
            assert!(ops(c).is_empty());
            stats(db, 1);
            // Inert remnants of a pre-0.23 installation.
            c.execute_batch("CREATE TABLE sync_state(id INTEGER PRIMARY KEY,last_seq INTEGER);
                CREATE TABLE sync_server_state(server_id TEXT,account_id TEXT,last_seq INTEGER);
                CREATE TABLE sync_outbox(event_id TEXT PRIMARY KEY,event_type TEXT,record_id TEXT,payload TEXT,created_at TEXT);
                INSERT INTO sync_state VALUES(1,99);
                INSERT INTO sync_server_state VALUES('old','lab',17);
                INSERT INTO sync_outbox VALUES('legacy','history.create','private','{}','then')").unwrap();
        }
        "enable" => {
            stats(db, 1);
            pair(c);
            for id in ["shared", "keep", "cancel"] {
                db.insert_local_history_record(&record(db, id, 0)).unwrap();
                edit(db, id, "updated", None);
            }
            assert_eq!(ops(c).len(), 6);
            let sent = submissions(&["shared"]);
            let accepted = response(&[("shared", EnvelopeStatus::Accepted)]);
            assert_eq!(reply(c, SPACE, &sent, &accepted).unwrap(), 1);
            db.delete_history_record("keep").unwrap();
            assert_eq!(ops(c).len(), 4);
        }
        "narrow" => {
            let s = space(c);
            assert!(s.scope_history && s.scope_edits);
            transaction(c, |tx| {
                store::update_sync_scope_tx(tx, SPACE, false, false).unwrap()
            });
            assert_eq!(ops(c), ["delete:keep"]);
            db.delete_history_record("shared").unwrap();
            db.insert_local_history_record(&record(db, "private", 0))
                .unwrap();
            edit(db, "private", "local only", None);
        }
        "verify" => {
            let s = space(c);
            assert!(!s.scope_history && !s.scope_edits);
            assert_eq!((s.scope_version, s.acked_scope_version), (2, 1));
            assert!(row(db, "private").unwrap().edited_text.as_deref() == Some("local only"));
            db.delete_history_record("private").unwrap();
            db.delete_history_record("local").unwrap();
            assert_eq!(ops(c), ["delete:keep", "delete:shared"]);
            assert!(super::sync_v2::scope::can_send_outbox_op(
                &s.scope_config(),
                "history.delete",
                true
            ));
            assert!(!super::sync_v2::scope::can_send_outbox_op(
                &s.scope_config(),
                "history.create",
                true
            ));
            revisions(c, 4, 0);
            stats(db, 5);
        }
        _ => panic!(),
    }
    assert_eq!(number(c, OLD_TABLES), 3);
    assert_eq!(number(c, "SELECT last_seq FROM sync_state"), 99);
    assert_eq!(number(c, "SELECT last_seq FROM sync_server_state"), 17);
    assert_eq!(
        strings(c, "SELECT event_id FROM sync_outbox WHERE payload='{}'"),
        ["legacy"]
    );
    assert!(!ops(c)
        .iter()
        .any(|s| s.contains("legacy") || s.contains("private") || s.contains("local")));
}
fn submissions(ids: &[&str]) -> Vec<EnvelopeSubmission> {
    ids.iter()
        .map(|id| EnvelopeSubmission {
            op_id: format!("create:{id}"),
            domain: SyncDomain::History,
            object_id: id.to_string(),
            revision: 0,
            nonce: String::new(),
            ciphertext: String::new(),
        })
        .collect()
}

fn response(items: &[(&str, EnvelopeStatus)]) -> PushEnvelopesResponse {
    PushEnvelopesResponse {
        latest_seq: 1,
        results: items
            .iter()
            .map(|(id, status)| EnvelopeResult {
                op_id: format!("create:{id}"),
                status: *status,
                seq: 1,
            })
            .collect(),
    }
}

fn batch(db: &Database, step: &str) {
    use EnvelopeStatus::{Accepted, Duplicate, StaleIgnored};
    let c = db.connection();
    let first = submissions(&["a", "b", "c", "d"]);
    let partial = response(&[
        ("a", Accepted),
        ("b", Duplicate),
        ("a", Duplicate),
        ("c", StaleIgnored),
        ("held", Accepted),
        ("unknown", Accepted),
    ]);
    match step {
        "seed" => {
            pair(c);
            for id in ["a", "b", "c", "d", "held"] {
                db.insert_local_history_record(&record(db, id, 0)).unwrap();
            }
            c.execute_batch("CREATE TRIGGER reject_ack BEFORE DELETE ON sync_outbox_ops WHEN old.record_id='b' BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
            assert!(reply(c, SPACE, &first, &partial).is_err());
            assert_eq!(ops(c).len(), 5);
            c.execute_batch("DROP TRIGGER reject_ack").unwrap();
        }
        "partial" => {
            super::check_replay(reply(c, "unrelated", &first, &partial).unwrap());
            assert_eq!(ops(c).len(), 5);
            assert_eq!(reply(c, SPACE, &first, &partial).unwrap(), 2);
            assert_eq!(ops(c), ["create:c", "create:d", "create:held"]);
            assert_eq!(number(c,"SELECT count(*) FROM sync_outbox_ops WHERE attempt_count=1 AND last_error IS NOT NULL"),2);
        }
        "retry" => {
            assert_eq!(ops(c), ["create:c", "create:d", "create:held"]);
            assert_eq!(
                reply(
                    c,
                    SPACE,
                    &submissions(&["c", "d"]),
                    &response(&[
                        ("a", Accepted),
                        ("d", Duplicate),
                        ("d", Duplicate),
                        ("c", Accepted),
                        ("held", Accepted)
                    ])
                )
                .unwrap(),
                2
            );
        }
        "verify" => {
            let replay = reply(c, SPACE, &submissions(&["a", "b"]), &partial).unwrap();
            super::check_replay(replay);
            assert_eq!(ops(c), ["create:held"]);
            assert_eq!(number(c, "SELECT attempt_count FROM sync_outbox_ops"), 0);
        }
        _ => panic!(),
    }
    revisions(c, 5, 0);
    stats(db, 5);
}

fn location(id: &str) -> PathBuf {
    // Exercise the normal absolute paths produced by the desktop shell,
    // including Windows paths without the canonical verbatim prefix.
    env::current_dir()
        .unwrap()
        .join("recordings")
        .join(format!("{id}.wav"))
}
// 20 ms mono, 16 kHz PCM. No microphone or audio service.
fn wav(id: &str) -> Vec<u8> {
    let mut out = b"RIFF".to_vec();
    out.extend(676u32.to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend([1, 0, 1, 0]);
    out.extend(16000u32.to_le_bytes());
    out.extend(32000u32.to_le_bytes());
    out.extend([2, 0, 16, 0]);
    out.extend(b"data");
    out.extend(640u32.to_le_bytes());
    for i in 0..320 {
        let sample = (i as f32 * 0.17).sin() * f32::from(id.as_bytes()[0]) * 20.;
        out.extend((sample as i16).to_le_bytes());
    }
    out
}
fn audio(id: &str) -> String {
    let p = location(id);
    fs::write(&p, wav(id)).unwrap();
    p.into_os_string().into_string().unwrap()
}
fn insert_audio(db: &Database, id: &str, age: i64, failed: bool) {
    let mut r = record(db, id, age);
    r.audio_path = Some(audio(id));
    r.error_code = i32::from(failed);
    assert!(db.insert_local_history_record(&r).unwrap());
}
fn verify_audio(db: &Database, id: &str, file: &str) {
    let path = location(file);
    assert!(row(db, id).unwrap().audio_path.as_deref() == path.to_str());
    assert!(fs::read(path).unwrap() == wav(file));
}
fn remote(c: &Connection, op: HistoryOpPayload) {
    transaction(c, |tx| {
        assert_eq!(
            store::apply_remote_history_op_tx(tx, SPACE, DEVICE, &op, 30).unwrap(),
            store::RemoteApplyOutcome::Applied
        )
    });
}
fn audio_case(db: &Database, scenario: &str, step: &str) {
    let c = db.connection();
    if step == "seed" {
        pair(c);
    } else {
        space(c);
    }
    match scenario {
        "retention" => retention(db, step),
        "replace" => match step {
            "seed" => insert_audio(db, "old", 8, false),
            "swap" => {
                verify_audio(db, "old", "old");
                replace_during_cleanup(db, || {
                    c.execute(
                        "UPDATE history_record SET audio_path=? WHERE id='old'",
                        [audio("new")],
                    )
                    .unwrap();
                });
            }
            "verify" => {
                assert!(!location("old").exists());
                verify_audio(db, "old", "new");
                stats(db, 1);
                db.delete_history_record("old").unwrap();
                assert!(!location("new").exists());
                assert_eq!(ops(c), ["delete:old"]);
            }
            _ => panic!(),
        },
        "retry" => match step {
            "seed" => {
                insert_audio(db, "blocked", 40, false);
                edit(db, "blocked", "final", None);
                fs::remove_file(location("blocked")).unwrap();
                fs::create_dir(location("blocked")).unwrap();
            }
            "blocked" => {
                // Text expires before audio here. The whole row must go.
                db.cleanup_history_retention(30, 90).unwrap();
                assert!(row(db, "blocked").unwrap().audio_path.is_some());
                assert!(db.delete_history_record("blocked").is_err());
                fs::remove_dir(location("blocked")).unwrap();
                audio("blocked");
                c.execute_batch("CREATE TRIGGER reject_retention BEFORE DELETE ON history_record BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
                assert!(db.cleanup_history_retention(30, 90).is_err());
                super::check_failed_retention(&location("blocked"));
                assert!(row(db, "blocked").unwrap().edited_text.as_deref() == Some("final"));
                c.execute_batch("DROP TRIGGER reject_retention").unwrap();
            }
            "retry" => {
                assert_eq!(number(c, "SELECT count(*) FROM history_edit_versions"), 1);
                db.cleanup_history_retention(30, 90).unwrap();
            }
            "verify" => {
                assert!(row(db, "blocked").is_none());
                assert_eq!(number(c, "SELECT count(*) FROM history_edit_versions"), 0);
                stats(db, 1);
            }
            _ => panic!(),
        },
        "pending" => match step {
            "seed" => {
                insert_audio(db, "remote", 0, false);
                remote(
                    c,
                    HistoryOpPayload::Delete(HistoryDeletePayload {
                        schema: 1,
                        record_id: "remote".into(),
                        source_device_id: "peer".into(),
                        hlc: "0000000000000010-000001-peer".into(),
                        deleted_at: Utc::now().to_rfc3339(),
                    }),
                );
                assert!(row(db, "remote").is_none() && location("remote").exists());
            }
            "blocked" => {
                assert_eq!(
                    number(c, "SELECT count(*) FROM sync_pending_audio_deletes"),
                    1
                );
                fs::remove_file(location("remote")).unwrap();
                fs::create_dir(location("remote")).unwrap();
                assert_eq!(db.flush_pending_audio_deletes().unwrap(), 0);
                assert_eq!(
                    number(c, "SELECT count(*) FROM sync_pending_audio_deletes"),
                    1
                );
                fs::remove_dir(location("remote")).unwrap();
                audio("remote");
            }
            "flush" => assert_eq!(db.flush_pending_audio_deletes().unwrap(), 1),
            "verify" => {
                assert!(!location("remote").exists());
                assert_eq!(
                    number(c, "SELECT count(*) FROM sync_pending_audio_deletes"),
                    0
                );
                assert!(ops(c).is_empty());
                stats(db, 1);
            }
            _ => panic!(),
        },
        _ => panic!(),
    }
    if scenario != "replace" {
        assert_eq!(
            number(
                c,
                "SELECT count(*) FROM sync_outbox_ops WHERE op_type='history.delete'"
            ),
            0
        );
    }
}
fn retention(db: &Database, step: &str) {
    let c = db.connection();
    let failure = uuid::Uuid::from_u128(321);
    match step {
        "seed" => {
            let mut s = db.get_settings().unwrap();
            s.audio_retention_days = 3;
            s.text_retention_days = 20;
            db.save_settings(&s).unwrap();
            remote(
                c,
                HistoryOpPayload::Create(HistoryCreatePayload {
                    schema: 1,
                    record_id: "synced".into(),
                    source_device_id: "peer".into(),
                    timestamp: (Utc::now() - Duration::days(12)).to_rfc3339(),
                    text: "retain".into(),
                    original_text: None,
                    ai_correction_applied: false,
                    llm_invoked: false,
                    mode: "assistant_raw".into(),
                    duration_ms: 100,
                    asr_model_name: None,
                    llm_model_name: None,
                    target_app_platform: None,
                    target_app_key: None,
                    target_app_name: None,
                }),
            );
            insert_audio(db, "text", 25, false);
            insert_audio(db, "sound", 6, false);
            insert_audio(db, "failed", 6, true);
            insert_audio(db, "fresh", 0, false);
        }
        "failed" => {
            failed(db, failure, audio("draft"));
            verify_audio(db, &failure.to_string(), "draft");
            assert!(row(db, &failure.to_string()).unwrap().error_code != 0);
            assert!(row(db, "text").is_none() && row(db, "failed").is_none());
            assert!(row(db, "sound").unwrap().audio_path.is_none());
            for id in ["text", "failed", "sound"] {
                assert!(!location(id).exists());
            }
            insert_audio(db, "page", 25, false);
            insert_audio(db, "missing", 6, false);
            fs::remove_file(location("missing")).unwrap();
        }
        "page" => {
            page(db, 1, "");
            page(db, 0, "search");
            verify_audio(db, "page", "page");
            let rows = page(db, 0, "");
            assert!(!rows.iter().any(|r| r.id == "page"));
            assert!(rows
                .iter()
                .any(|r| r.id == "missing" && r.audio_path.is_none()));
        }
        "verify" => {
            assert!(row(db, "page").is_none() && !location("page").exists());
            assert!(row(db, "sound").unwrap().text == "甲乙");
            assert!(row(db, "missing").unwrap().audio_path.is_none());
            verify_audio(db, "fresh", "fresh");
            verify_audio(db, &failure.to_string(), "draft");
            stats(db, 5);
            revisions(c, 5, 0);
        }
        _ => panic!(),
    }
    let peer = row(db, "synced").unwrap();
    assert!(peer.source_device_id.as_deref() == Some("peer") && peer.text == "retain");
    assert_eq!(number(c,"SELECT count(*) FROM sync_outbox_ops WHERE record_id='failed' OR record_id='synced' OR record_id LIKE '00000000-%'"),0);
    assert_eq!(number(c, "SELECT count(*) FROM history_tombstones"), 0);
}
