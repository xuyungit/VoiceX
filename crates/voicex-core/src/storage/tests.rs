use super::*;
use crate::sync_v2::store::{
    OverviewScope, get_app_usage_stats_scoped_in, get_daily_activity_scoped_in,
    get_overview_usage_stats_in,
};
use chrono::NaiveDate;

#[test]
fn recording_ready_sound_defaults_off_only_for_new_profiles() {
    let conn = setup_conn();
    let enabled = || {
        read_settings_for_update(&conn)
            .unwrap()
            .play_recording_ready_sound
    };
    assert!(!enabled());

    set_user_config_value_in(&conn, "app_settings", "{}").unwrap();
    assert!(enabled());
    for saved in [false, true] {
        let settings = AppSettings {
            play_recording_ready_sound: saved,
            ..AppSettings::default()
        };
        write_settings_in(&conn, &settings).unwrap();
        assert_eq!(enabled(), saved);
    }
}

#[test]
fn x_asr_defaults_only_fill_missing_preferences() {
    let defaults = AppSettings::default();
    let old = decode_settings(serde_json::json!({"xAsrHotwordScore": 1.5})).unwrap();
    assert_eq!(old.x_asr_hotword_score, 1.5);
    assert_eq!(old.x_asr_idle_minutes, defaults.x_asr_idle_minutes);

    let pinned = decode_settings(serde_json::json!({"xAsrIdleMinutes": 0})).unwrap();
    assert_eq!(pinned.x_asr_hotword_score, defaults.x_asr_hotword_score);
    assert_eq!(pinned.x_asr_idle_minutes, 0);
}

fn migrate_schema(conn: &Connection) -> Result<(), StorageError> {
    migrate_schema_with(conn, |_| Ok(()))
}

fn apply_batch(conn: &Connection, rows: &[&RetentionCandidate]) -> Result<bool, StorageError> {
    apply_retention_batch(conn, rows, |_| Ok(()))
}

fn search_conn() -> Connection {
    let conn = recording_conn();
    conn.execute_batch(
        "ALTER TABLE history_record ADD COLUMN edited_text TEXT;
         CREATE TABLE device_registry (device_id TEXT PRIMARY KEY, device_name TEXT);
         INSERT INTO history_record (id, timestamp, text, original_text, edited_text) VALUES
         ('a', '2026-11-01', '今天完成标定', '支座返利', '支座反力已确认'),
         ('b', '2026-11-02', 'OPENAI 50% a_b C:\\audio', NULL, NULL),
         ('c', '2026-11-03', 'openai 500 axb C:audio', NULL, NULL);
         INSERT INTO history_record (id, timestamp, text, original_text, mode, error_code) VALUES
         ('d', '2026-11-04', 'Bearing calibration', '支座标定', 'translate_en_hands_free', 0),
         ('e', '2026-11-04', 'Calibration complete', '标定完成', 'translate_read', 0),
         ('f', '2026-11-05', '', NULL, 'assistant_raw', 1);",
    )
    .unwrap();
    conn
}

fn search_ids(conn: &Connection, query: &str, kind: HistoryRecordType) -> Vec<String> {
    search_history_in(conn, 20, 0, query, kind, None)
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect()
}

#[test]
fn history_search_matches_all_keywords_across_text_versions_and_literal_symbols() {
    let conn = search_conn();
    for query in ["反力", "返利", "反力 标定", "  标定\t反力\u{3000}返利  "] {
        assert_eq!(search_ids(&conn, query, HistoryRecordType::All), ["a"]);
    }
    for query in ["50%", "a_b", "C:\\audio"] {
        assert_eq!(search_ids(&conn, query, HistoryRecordType::All), ["b"]);
    }
    assert_eq!(
        search_ids(&conn, "openai", HistoryRecordType::All),
        ["c", "b"]
    );
    assert!(search_ids(&conn, "反力 openai", HistoryRecordType::All).is_empty());
    assert!(search_ids(&conn, "' OR 1=1 --", HistoryRecordType::All).is_empty());
    // Error messages and provider/device labels do not participate in text search.
    conn.execute("UPDATE history_record SET error_message = 'network', asr_model_name = 'network' WHERE id = 'f'", []).unwrap();
    assert!(search_ids(&conn, "network", HistoryRecordType::All).is_empty());
}

#[test]
fn history_search_handles_long_literal_terms_and_many_keywords_without_truncation() {
    let conn = search_conn();
    let kind = HistoryRecordType::All;
    let repeated = "OpenAI OPENAI ".repeat(500);
    assert_eq!(search_ids(&conn, &repeated, kind), ["c", "b"]);
    assert_eq!(count_history_in(&conn, &repeated, kind, None).unwrap(), 2);

    let words = (0..1100)
        .map(|i| format!("term{i:04}"))
        .collect::<Vec<_>>()
        .join(" ");
    let literal = "中%_".repeat(11000);
    conn.execute(
        "UPDATE history_record SET text = ?1, edited_text = ?2 WHERE id = 'a'",
        [&words, &literal],
    )
    .unwrap();
    for query in [&words, &literal] {
        assert_eq!(search_ids(&conn, query, kind), ["a"]);
        assert_eq!(count_history_in(&conn, query, kind, None).unwrap(), 1);
        let missing = format!("{query}z");
        assert!(search_ids(&conn, &missing, kind).is_empty());
        assert_eq!(count_history_in(&conn, &missing, kind, None).unwrap(), 0);
    }
}

#[test]
fn history_count_matches_the_search_it_summarizes() {
    let conn = search_conn();
    for (query, kind) in [
        ("", HistoryRecordType::All),
        ("标定", HistoryRecordType::All),
        ("openai", HistoryRecordType::Dictation),
        ("标定", HistoryRecordType::Translation),
        ("", HistoryRecordType::Failed),
        ("50%", HistoryRecordType::All),
    ] {
        assert_eq!(
            count_history_in(&conn, query, kind, None).unwrap() as usize,
            search_ids(&conn, query, kind).len(),
            "query={query:?}"
        );
    }
    assert_eq!(
        HISTORY_MODE_TRANSLATE_PREFIX,
        crate::gesture::ProcessingIntent::TranslateEn.as_str()
    );
}

#[test]
fn history_search_filters_types_and_paginates_with_stable_ties() {
    let conn = search_conn();
    assert_eq!(
        search_ids(&conn, "", HistoryRecordType::Dictation),
        ["c", "b", "a"]
    );
    assert_eq!(
        search_ids(&conn, "标定", HistoryRecordType::Translation),
        ["d"]
    );
    assert_eq!(
        search_ids(&conn, "标定", HistoryRecordType::TranslateRead),
        ["e"]
    );
    assert_eq!(search_ids(&conn, "", HistoryRecordType::Failed), ["f"]);
    let ids = (0..3)
        .flat_map(|page| {
            search_history_in(&conn, 2, page * 2, "", HistoryRecordType::All, None).unwrap()
        })
        .map(|record| record.id)
        .collect::<Vec<_>>();
    assert_eq!(ids, ["f", "e", "d", "c", "b", "a"]);
    // A keyword on the oldest row is found without first fetching the preceding pages.
    assert_eq!(
        search_history_in(&conn, 1, 0, "反力", HistoryRecordType::All, None).unwrap()[0].id,
        "a"
    );
    // Target app filter narrows both search pages and counts (case-insensitively).
    conn.execute(
        "UPDATE history_record SET target_app_platform = 'macos', target_app_key = 'com.todesktop.cursor', target_app_name = 'Cursor' WHERE id IN ('a', 'c')",
        [],
    )
    .unwrap();
    let app_ids = search_history_in(
        &conn,
        20,
        0,
        "",
        HistoryRecordType::All,
        Some(" COM.TODESKTOP.CURSOR "),
    )
    .unwrap()
    .into_iter()
    .map(|r| r.id)
    .collect::<Vec<_>>();
    assert_eq!(app_ids, ["c", "a"]);
    assert_eq!(
        count_history_in(
            &conn,
            "",
            HistoryRecordType::All,
            Some(" COM.TODESKTOP.CURSOR ")
        )
        .unwrap(),
        2
    );
}

#[test]
fn last_dictation_uses_local_edits_beyond_the_first_history_page() {
    let conn = recording_conn();
    conn.execute_batch(
        "ALTER TABLE history_record ADD COLUMN edited_text TEXT;
         WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i + 1 FROM n WHERE i < 51)
         INSERT INTO history_record(id,timestamp,text,source_device_id)
         SELECT CAST(i AS TEXT),'2026-12-15','peer','other' FROM n;
         INSERT INTO history_record(id,timestamp,text,mode,error_code) VALUES
         ('read','2026-12-14','translation','translate_read',0),
         ('failed','2026-12-13','draft','assistant_raw',1);",
    )
    .unwrap();
    let latest = || latest_dictation_text_in(&conn, "local").unwrap();
    assert_eq!(latest(), None);
    conn.execute_batch(
        "INSERT INTO history_record(id,timestamp,text,edited_text,source_device_id) VALUES
         ('legacy','2026-12-11','legacy','',NULL),
         ('local','2026-12-12','original','edited','local');",
    )
    .unwrap();
    assert_eq!(latest().as_deref(), Some("edited"));
    assert_eq!(
        latest_dictation_text_in(&conn, "different")
            .unwrap()
            .as_deref(),
        Some("legacy")
    );
}

fn recording_conn() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE history_record (
             id TEXT PRIMARY KEY, timestamp TEXT DEFAULT '', text TEXT DEFAULT '',
             original_text TEXT, ai_correction_applied INTEGER DEFAULT 0,
             llm_invoked INTEGER DEFAULT 0, mode TEXT DEFAULT 'assistant_raw',
             duration_ms INTEGER DEFAULT 0, audio_path TEXT, is_final INTEGER DEFAULT 1,
             error_code INTEGER DEFAULT 0, error_message TEXT, source_device_id TEXT,
             asr_model_name TEXT, llm_model_name TEXT,
             target_app_platform TEXT, target_app_key TEXT, target_app_name TEXT,
             has_edit_conflict INTEGER NOT NULL DEFAULT 0,
             active_edit_id TEXT, edit_source TEXT
         );
         CREATE TABLE usage_stats (
             id INTEGER PRIMARY KEY, total_recording_count INTEGER DEFAULT 0,
             total_duration_ms INTEGER DEFAULT 0, total_characters INTEGER DEFAULT 0,
             llm_correction_count INTEGER DEFAULT 0, last_updated TEXT
         );
         INSERT INTO usage_stats (id) VALUES (1);
         CREATE TABLE device_usage_stats (
             device_id TEXT PRIMARY KEY, total_recording_count INTEGER DEFAULT 0
         );",
    )
    .unwrap();
    migrate_recording_counts(&conn).unwrap();
    conn
}

fn recording(id: &str) -> HistoryRecord {
    HistoryRecord {
        id: id.into(),
        timestamp: Utc::now().to_rfc3339(),
        text: "hello".into(),
        original_text: None,
        ai_correction_applied: false,
        llm_invoked: true,
        mode: "assistant_raw".into(),
        duration_ms: 1200,
        audio_path: None,
        is_final: true,
        error_code: HISTORY_ERROR_NONE,
        error_message: None,
        source_device_id: Some("device-a".into()),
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

fn recording_totals(conn: &Connection) -> (i64, i64, i64, i64) {
    conn.query_row(
        "SELECT total_recording_count, total_duration_ms, total_characters,
                llm_correction_count FROM usage_stats WHERE id = 1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )
    .unwrap()
}

#[test]
fn recording_count_repairs_large_synced_history_and_preserves_deleted_totals() {
    let conn = recording_conn();
    conn.execute_batch(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 17000)
         INSERT INTO history_record (id, source_device_id) SELECT CAST(i AS TEXT), 'device-a' FROM n;
         INSERT INTO history_record (id, mode) VALUES ('reading', 'translate_read');
         INSERT INTO history_record (id, error_code) VALUES ('failure', 1);
         UPDATE usage_stats SET total_recording_count = 3,
             total_duration_ms = 12345, total_characters = 67890, llm_correction_count = 123;
         INSERT INTO device_usage_stats VALUES ('device-a', 3);",
    )
    .unwrap();

    migrate_recording_counts(&conn).unwrap();
    assert_eq!(recording_totals(&conn), (17000, 12345, 67890, 123));
    let device_count: i64 = conn
        .query_row(
            "SELECT total_recording_count FROM device_usage_stats",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(device_count, 17000);
    migrate_recording_counts(&conn).unwrap();
    assert_eq!(recording_totals(&conn).0, 17000);

    conn.execute_batch(
        "DELETE FROM history_record;
         UPDATE usage_stats SET total_recording_count = 18000;",
    )
    .unwrap();
    migrate_recording_counts(&conn).unwrap();
    assert_eq!(recording_totals(&conn).0, 18000);
}

#[test]
fn recording_count_failure_rolls_back_history_and_can_be_retried() {
    let conn = daily_stats_conn();
    conn.execute_batch(
        "CREATE TRIGGER reject_count BEFORE UPDATE OF total_recording_count ON usage_stats
         BEGIN SELECT RAISE(ABORT, 'test count failure'); END;",
    )
    .unwrap();
    let record = recording("retry");
    assert!(insert_local_history_record_in(&conn, &record).is_err());
    let history_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM history_record", [], |r| r.get(0))
        .unwrap();
    assert_eq!(history_count, 0);
    assert_eq!(recording_totals(&conn), (0, 0, 0, 0));
    conn.execute_batch("DROP TRIGGER reject_count;").unwrap();
    assert!(insert_local_history_record_in(&conn, &record).unwrap());
    assert_eq!(recording_totals(&conn), (1, 1200, 5, 1));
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
fn legacy_settings_read_and_startup_agree_without_repeated_writes() {
    use serde_json::json;

    for model_version in [0, 1] {
        for hotkey_version in [0, 1] {
            let conn = setup_conn();
            let raw = json!({
                "modelDefaultsVersion": model_version,
                "hotkeyDefaultsVersion": hotkey_version,
                "llmOpenaiModel": "gpt-4o-mini",
                "openaiAsrModel": "my-deployment",
                "ttsHotkeyConfig": "50|2304|0",
                "textInjectionOverrides": [{
                    "platform": "macos", "appName": "Windows App", "mode": "pasteboard",
                    "matchKind": "bundle_id", "matchValue": " COM.MICROSOFT.RDC.MACOS "
                }],
                "unknownField": "untouched on read"
            });
            set_user_config_value_in(&conn, "app_settings", &raw.to_string()).unwrap();
            let writes = conn.total_changes();
            let read = read_settings_for_update(&conn).unwrap();
            assert_eq!(conn.total_changes(), writes);
            assert_eq!(read_settings_blob(&conn), raw);
            assert_eq!(read.openai_asr_refine_model, "my-deployment");
            let expected = if model_version == 0 {
                crate::settings::llm::default_openai_model()
            } else {
                "gpt-4o-mini"
            };
            assert_eq!(read.llm_openai_model, expected);
            assert!(read.text_injection_overrides[0].skip_clipboard_restore);
            assert_eq!(
                read.text_injection_overrides[0].match_value,
                "com.microsoft.rdc.macos"
            );

            migrate_settings_blob(&conn);
            let stored = read_settings_blob(&conn);
            assert_eq!(
                stored["textInjectionOverrides"][0]["matchValue"],
                " COM.MICROSOFT.RDC.MACOS "
            );
            assert_eq!(stored["ttsHotkeyConfig"], "306|2304|0");
            assert!(stored.get("unknownField").is_none());
            assert_eq!(
                serde_json::to_value(read_settings_for_update(&conn).unwrap()).unwrap(),
                serde_json::to_value(read).unwrap()
            );
            migrate_settings_blob(&conn);
            assert_eq!(conn.total_changes(), writes + 1);
        }
    }
}

#[test]
fn startup_leaves_current_and_unreadable_settings_intact() {
    let conn = setup_conn();
    let mut current = serde_json::to_value(AppSettings::default()).unwrap();
    current["unknownField"] = true.into();
    for (raw, readable) in [
        (current.to_string(), true),
        ("{".into(), false),
        (r#"{"hotkeyConfig":[]}"#.into(), false),
    ] {
        set_user_config_value_in(&conn, "app_settings", &raw).unwrap();
        let writes = conn.total_changes();
        migrate_settings_blob(&conn);
        assert_eq!(read_settings_for_update(&conn).is_ok(), readable);
        assert_eq!(conn.total_changes(), writes);
        assert_eq!(
            get_user_config_value_in(&conn, "app_settings").unwrap(),
            Some(raw)
        );
    }
}

#[test]
fn hunyuan_rename_upgrades_only_the_preview_engine_once() {
    for (before, after) in [
        ("Hy-ASR-3.0-preview", "Hy-ASR"),
        ("16k_zh_en_2.0", "16k_zh_en_2.0"),
    ] {
        let conn = setup_conn();
        let settings = AppSettings {
            asr_provider_type: "tencent".into(),
            tencent_asr_model: before.into(),
            tencent_asr_app_id: "123456".into(),
            tencent_asr_secret_id: "test-id".into(),
            tencent_asr_secret_key: "test-key".into(),
            ..AppSettings::default()
        };
        let mut expected = serde_json::to_value(settings).unwrap();
        set_user_config_value_in(&conn, "app_settings", &expected.to_string()).unwrap();
        let writes = conn.total_changes();
        assert_eq!(
            read_settings_for_update(&conn).unwrap().tencent_asr_model,
            after
        );
        assert_eq!(conn.total_changes(), writes);
        expected["tencentAsrModel"] = after.into();
        migrate_settings_blob(&conn);
        assert_eq!(read_settings_blob(&conn), expected);
        migrate_settings_blob(&conn);
        assert_eq!(conn.total_changes(), writes + u64::from(before != after));
    }
}

#[test]
fn migrate_settings_blob_upgrades_model_settings_without_changing_custom_endpoints() {
    let conn = setup_conn();
    let mut raw = serde_json::to_value(AppSettings::default()).unwrap();
    raw["modelDefaultsVersion"] = 0.into();
    raw["llmOpenaiModel"] = "gpt-4o-mini".into();
    raw["geminiLiveModel"] = "gemini-3.1-flash-live-preview".into();
    raw["qwenAsrModel"] = "qwen3-asr-flash-realtime-2025-10-27".into();
    raw["qwenAsrBatchModel"] = "qwen3-asr-flash-2026-02-10".into();
    raw["funasrModel"] = "fun-asr-realtime-2025-11-07".into();
    let mut expected = raw.clone();
    expected["modelDefaultsVersion"] = 1.into();
    expected["llmOpenaiModel"] = crate::settings::llm::default_openai_model().into();
    expected["geminiLiveModel"] = "gemini-3.8-live".into();
    expected["qwenAsrModel"] = "qwen3-asr-flash-realtime".into();
    expected["qwenAsrBatchModel"] = "qwen3-asr-flash".into();
    expected["funasrModel"] = crate::settings::asr::default_model("funasr").into();
    conn.execute(
        "INSERT INTO user_config (key,value) VALUES ('app_settings',?1)",
        params![raw.to_string()],
    )
    .unwrap();
    migrate_settings_blob(&conn);
    assert_eq!(read_settings_blob(&conn), expected);
    migrate_settings_blob(&conn);
    assert_eq!(read_settings_blob(&conn), expected);
}

#[test]
fn only_configured_legacy_volc_tts_uses_v2() {
    use crate::settings::SeedTtsModel::{V2, V3};
    use serde_json::json;

    let model = |raw| decode_settings(raw).unwrap().volc_tts_model;
    assert_eq!(model(json!({})), V3);
    assert_eq!(
        model(json!({
            "ttsProviderType": "edge", "volcTtsSpeaker": "zh_female_vv_uranus_bigtts",
            "volcTtsResourceId": "seed-tts-2.0", "volcTtsApiKey": ""
        })),
        V3
    );
    assert_eq!(model(json!({"ttsProviderType": "volcengine"})), V2);
    for mut raw in [
        json!({"volcTtsSpeaker": "custom-v2"}),
        json!({"volcTtsResourceId": "seed-icl-2.0"}),
        json!({"volcTtsApiKey": "configured"}),
        json!({"ttsTranslateVoiceOverrides": {"volcengine":"translator-v2"}}),
    ] {
        raw["ttsProviderType"] = "edge".into();
        let settings = decode_settings(raw).unwrap();
        assert_eq!(settings.tts_provider_type, "edge");
        assert_eq!(settings.volc_tts_model, V2);
    }
    for saved in [V2, V3] {
        assert_eq!(
            model(json!({
                "volcTtsModel": saved, "ttsProviderType": "volcengine", "volcTtsSpeaker": "custom-v2"
            })),
            saved
        );
    }
}

#[test]
fn migrate_settings_blob_updates_only_the_retired_volcengine_default_and_is_idempotent() {
    let conn = setup_conn();
    let mut settings = AppSettings::default();
    settings.llm_volcengine_model = "doubao-seed-2-0-mini-260215".into();
    settings
        .llm_custom_endpoints
        .push(crate::settings::CustomLlmEndpoint {
            id: "mine".into(),
            name: "Custom".into(),
            base_url: "https://custom.example/v1".into(),
            api_key: "fake-key".into(),
            model: settings.llm_volcengine_model.clone(),
            api_mode: "chat_completions".into(),
            reasoning_effort: String::new(),
            extra_body: String::new(),
        });
    settings.llm_active_custom_endpoint_id = "mine".into();
    let mut expected = serde_json::to_value(&settings).unwrap();
    conn.execute(
        "INSERT INTO user_config (key, value) VALUES ('app_settings', ?1)",
        params![serde_json::to_string(&settings).unwrap()],
    )
    .unwrap();
    migrate_settings_blob(&conn);
    expected["llmVolcengineModel"] =
        serde_json::json!(crate::settings::llm::default_volcengine_model());
    assert_eq!(read_settings_blob(&conn), expected);
    migrate_settings_blob(&conn);
    assert_eq!(read_settings_blob(&conn), expected);
}

#[test]
fn migrating_an_inactive_gemini_relay_keeps_the_selected_custom_endpoint() {
    let conn = setup_conn();
    let raw = serde_json::json!({
        "llmProviderType": "custom", "llmCustomBaseUrl": "https://custom.example.org",
        "llmCustomModel": "my-model", "llmCustomApiMode": "responses",
        "llmGeminiBaseUrl": "https://relay.example.org", "llmGeminiApiKey": "example"
    });
    set_user_config_value_in(&conn, "app_settings", &raw.to_string()).unwrap();
    migrate_settings_blob(&conn);
    let settings = read_settings_for_update(&conn).unwrap();
    let endpoints = &settings.llm_custom_endpoints;
    assert_eq!(endpoints.len(), 2);
    assert_eq!(settings.llm_active_custom_endpoint_id, endpoints[0].id);
    assert_eq!(endpoints[0].api_mode, "responses");
    assert_eq!(endpoints[1].api_mode, "gemini");
}

#[test]
fn migrate_settings_blob_persists_named_endpoint_and_drops_legacy_fields() {
    let conn = setup_conn();
    let legacy = r#"{
        "llmProviderType": "custom",
        "llmCustomBaseUrl": "https://api.deepseek.com",
        "llmCustomApiKey": "sk-legacy",
        "llmCustomModel": "deepseek-v4-flash",
        "llmCustomApiMode": "chat_completions"
    }"#;
    conn.execute(
        "INSERT INTO user_config (key, value) VALUES ('app_settings', ?1)",
        params![legacy],
    )
    .unwrap();

    migrate_settings_blob(&conn);

    let value = read_settings_blob(&conn);
    // New shape persisted.
    let endpoints = value["llmCustomEndpoints"].as_array().unwrap();
    assert_eq!(endpoints.len(), 1);
    assert_eq!(endpoints[0]["baseUrl"], "https://api.deepseek.com");
    assert_eq!(endpoints[0]["model"], "deepseek-v4-flash");
    let id = endpoints[0]["id"].as_str().unwrap().to_string();
    assert_eq!(value["llmActiveCustomEndpointId"], id);
    // Legacy fields are gone after re-serializing through AppSettings.
    assert!(value.get("llmCustomBaseUrl").is_none());
    assert!(value.get("llmCustomApiMode").is_none());
}

#[test]
fn migrate_settings_blob_is_idempotent() {
    let conn = setup_conn();
    let legacy = r#"{
        "llmProviderType": "custom",
        "llmCustomBaseUrl": "https://api.deepseek.com",
        "llmCustomApiKey": "sk-legacy",
        "llmCustomModel": "deepseek-v4-flash",
        "llmCustomApiMode": "chat_completions"
    }"#;
    conn.execute(
        "INSERT INTO user_config (key, value) VALUES ('app_settings', ?1)",
        params![legacy],
    )
    .unwrap();

    migrate_settings_blob(&conn);
    let id_after_first = read_settings_blob(&conn)["llmActiveCustomEndpointId"]
        .as_str()
        .unwrap()
        .to_string();

    // Second run must not regenerate the id or duplicate the endpoint.
    migrate_settings_blob(&conn);
    let value = read_settings_blob(&conn);
    assert_eq!(value["llmCustomEndpoints"].as_array().unwrap().len(), 1);
    assert_eq!(value["llmActiveCustomEndpointId"], id_after_first);
}

#[test]
fn migrate_settings_blob_noop_when_no_settings_row() {
    let conn = setup_conn();
    // Must not panic or insert anything when there's no settings row.
    migrate_settings_blob(&conn);
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM user_config", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0);
}

fn daily_stats_conn() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    migrate_schema(&conn).unwrap();
    conn
}

#[test]
fn retention_respects_both_cutoffs_and_only_purges_failures_with_audio() {
    let conn = daily_stats_conn();
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("old.opus");
    let audio = dir.path().join("audio.opus");
    std::fs::write(&old, b"old").unwrap();
    std::fs::write(&audio, b"audio").unwrap();
    conn.execute(
        "INSERT INTO history_record(id,timestamp,text,mode,duration_ms,audio_path,error_code) VALUES
         ('old','01','','raw',0,?1,0), ('text','01','','raw',0,NULL,0),
         ('audio','02','','raw',0,?2,0), ('failed','02','','raw',0,?3,1),
         ('empty','02','','raw',0,'  ',1), ('recent','03','','raw',0,?4,0)",
        params![old.to_str(), audio.to_str(), dir.path().join("missing").to_str(), dir.path().join("recent").to_str()],
    ).unwrap();
    let candidates = |t, a| retention_candidates(&conn, t, a).unwrap();
    let (text, audio_cutoff) = (Some("02"), Some("03"));
    assert!(candidates(None, None).is_empty());
    assert_eq!(candidates(text, None).len(), 2);
    assert_eq!(candidates(None, audio_cutoff).len(), 3);
    assert_eq!(candidates(audio_cutoff, text).len(), 5);
    let batch = candidates(text, audio_cutoff);
    assert_eq!(batch.len(), 4);
    assert!(apply_batch(&conn, &eligible_recordings(|_| Ok(()), &batch)).unwrap());
    assert!(!old.exists() && !audio.exists());
    let mut stmt = conn
        .prepare("SELECT id, audio_path IS NULL FROM history_record ORDER BY id")
        .unwrap();
    let rows: Vec<(String, bool)> = stmt
        .query_map([], |r| r.try_into())
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(
        rows,
        [
            ("audio".into(), true),
            ("empty".into(), false),
            ("recent".into(), false)
        ]
    );
    assert!(candidates(text, audio_cutoff).is_empty());
}

#[test]
fn retention_preserves_replaced_paths_and_retries_file_errors() {
    let conn = daily_stats_conn();
    let dir = tempfile::tempdir().unwrap();
    let replacement = dir.path().join("new.opus");
    std::fs::write(&replacement, b"new").unwrap();
    let blocked = dir.path().join("blocked");
    std::fs::create_dir(&blocked).unwrap();
    conn.execute(
        "INSERT INTO history_record(id,timestamp,text,mode,duration_ms,audio_path,error_code) VALUES
         ('expired','01','','raw',0,NULL,0), ('ok','02','','raw',0,?1,0),
         ('failed','02','','raw',0,?2,1), ('retry','02','','raw',0,?3,1)",
        params![dir.path().join("old").to_str(), dir.path().join("failed").to_str(), blocked.to_str()],
    ).unwrap();
    let pending = || retention_candidates(&conn, Some("02"), Some("03")).unwrap();
    let batch = pending();
    conn.execute(
        "UPDATE history_record SET audio_path = ?1 WHERE id != 'retry'",
        [replacement.to_str().unwrap()],
    )
    .unwrap();
    let ready = eligible_recordings(|_| Ok(()), &batch);
    assert_eq!(ready.len(), 3);
    assert!(!apply_batch(&conn, &ready).unwrap());
    assert_eq!(std::fs::read(&replacement).unwrap(), b"new");
    let kept: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM history_record WHERE audio_path = ?1",
            [replacement.to_str().unwrap()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(kept, 3);
    conn.execute(
        "UPDATE history_record SET timestamp = '04' WHERE id != 'retry'",
        [],
    )
    .unwrap();
    std::fs::remove_dir(&blocked).unwrap();
    std::fs::write(&blocked, b"retry").unwrap();
    assert!(apply_batch(&conn, &eligible_recordings(|_| Ok(()), &pending())).unwrap());
    assert!(!blocked.exists());
    assert!(pending().is_empty());
}

#[test]
fn retention_retries_after_rollback_without_losing_usage_or_leaving_edits() {
    let conn = daily_stats_conn();
    let file = tempfile::NamedTempFile::new().unwrap().into_temp_path();
    let mut record = recording("old");
    record.audio_path = Some(file.to_str().unwrap().to_owned());
    insert_local_history_record_in(&conn, &record).unwrap();
    let totals = recording_totals(&conn);
    let usage =
        || -> (i64, i64) {
            conn.query_row(
            "SELECT (SELECT total_characters FROM device_usage_stats WHERE device_id='device-a'),
                    (SELECT SUM(total_characters) FROM daily_usage_stats)",
            [], |r| r.try_into(),
        ).unwrap()
        };
    let baseline = usage();
    conn.execute_batch(
        "INSERT INTO post_edit_record(id,source_id,timestamp,payload) VALUES ('p','old','t','{}');
         INSERT INTO history_edit_versions(edit_id,record_id,source_device_id,edit_kind,hlc,edited_at,created_at)
            VALUES ('v','old','device-a','manual','h','t','t');
         CREATE TRIGGER reject_delete BEFORE DELETE ON history_record
         BEGIN SELECT RAISE(ABORT,'interrupted'); END;",
    ).unwrap();
    let cleanup = || {
        let rows = retention_candidates(&conn, Some("9999"), None).unwrap();
        apply_batch(&conn, &eligible_recordings(|_| Ok(()), &rows))
    };
    let counts = || -> (i64, i64, i64, i64, i64, i64) {
        conn.query_row(
            "SELECT (SELECT COUNT(*) FROM history_record WHERE audio_path IS NOT NULL),
                    (SELECT COUNT(*) FROM post_edit_record), (SELECT COUNT(*) FROM history_edit_versions),
                    (SELECT COUNT(*) FROM post_edit_deleted), (SELECT COUNT(*) FROM history_tombstones),
                    (SELECT COUNT(*) FROM sync_outbox_ops)",
            [], |r| r.try_into(),
        ).unwrap()
    };
    assert!(cleanup().is_err());
    assert!(file.is_file());
    assert_eq!(counts(), (1, 1, 1, 0, 0, 0));
    conn.execute_batch("DROP TRIGGER reject_delete").unwrap();
    assert!(cleanup().unwrap());
    assert!(!file.exists());
    assert_eq!(counts(), (0, 0, 0, 1, 0, 0));
    assert_eq!(recording_totals(&conn), totals);
    assert_eq!(usage(), baseline);
}

#[test]
fn local_stats_failure_rolls_back_history_and_all_counters_and_allows_retry() {
    for table in ["device_usage_stats", "daily_usage_stats"] {
        let conn = daily_stats_conn();
        conn.execute_batch(&format!(
            "CREATE TRIGGER reject_stats BEFORE INSERT ON {table}
             BEGIN SELECT RAISE(ABORT, 'test stats failure'); END;"
        ))
        .unwrap();
        let mut record = recording("retry-local");
        record.target_app_platform = Some("macos".into());
        record.target_app_key = Some("test.app".into());
        record.target_app_name = Some("Test".into());
        let persist = || insert_local_history_record_in(&conn, &record);
        assert!(persist().is_err());
        let row_counts: (i64, i64, i64, i64) = conn
            .query_row(
                "SELECT (SELECT COUNT(*) FROM history_record),
                    (SELECT COUNT(*) FROM counted_recordings),
                    (SELECT COUNT(*) FROM device_usage_stats),
                    (SELECT COUNT(*) FROM daily_usage_stats)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(row_counts, (0, 0, 0, 0));
        assert_eq!(recording_totals(&conn), (0, 0, 0, 0));

        conn.execute_batch("DROP TRIGGER reject_stats;").unwrap();
        assert!(persist().unwrap());
        assert!(!persist().unwrap());
        migrate_daily_usage_stats(&conn).unwrap();
        let today = Local::now().date_naive();
        let apps = get_app_usage_stats_scoped_in(
            &conn,
            "device-a",
            OverviewScope::Local,
            AppUsageRange::All,
            today,
        )
        .unwrap();
        assert_eq!(apps.len(), 1);
        assert_eq!(
            (
                apps[0].usage_count,
                apps[0].total_characters,
                apps[0].total_duration_ms,
                apps[0].llm_count
            ),
            (1, 5, 1200, 1)
        );
        let device_totals: (i64, i64, i64, i64) = conn.query_row(
            "SELECT total_recording_count, total_characters, total_duration_ms, llm_correction_count
             FROM device_usage_stats WHERE device_id = 'device-a'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        ).unwrap();
        assert_eq!(device_totals, (1, 5, 1200, 1));
        assert_eq!(recording_totals(&conn), (1, 1200, 5, 1));
    }
}

#[test]
fn local_stats_exclude_reads_failures_and_synced_history() {
    let conn = daily_stats_conn();
    let record = recording("local");
    insert_local_history_record_in(&conn, &record).unwrap();
    let mut reading = recording("reading");
    reading.mode = HISTORY_MODE_TRANSLATE_READ.into();
    insert_local_history_record_in(&conn, &reading).unwrap();
    let mut failed = recording("failed");
    failed.error_code = crate::storage::HISTORY_ERROR_ASR_FAILED;
    insert_local_history_record_in(&conn, &failed).unwrap();
    assert_eq!(recording_totals(&conn), (1, 1200, 5, 1));
    conn.execute(
        "INSERT INTO history_record(id, timestamp, text, mode, duration_ms, source_device_id)
         VALUES ('synced', ?1, 'remote', 'assistant_raw', 1200, 'other-device')",
        [Utc::now().to_rfc3339()],
    )
    .unwrap();

    let activity = get_daily_activity_scoped_in(
        &conn,
        "device-a",
        OverviewScope::Local,
        Local::now().date_naive(),
    )
    .unwrap();
    assert_eq!(activity.days.len(), 1);
    assert_eq!(activity.days[0].usage_count, 1);
    assert_eq!(activity.days[0].total_characters, 5);
    assert_eq!(activity.undated_count, 0);
    let device_rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM device_usage_stats", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(device_rows, 1);
    let remote = get_daily_activity_scoped_in(
        &conn,
        "other-device",
        OverviewScope::Local,
        Local::now().date_naive(),
    )
    .unwrap();
    assert!(remote.days.is_empty());
}

#[test]
fn daily_app_stats_aggregate_across_ranges_and_exclude_untracked() {
    let conn = daily_stats_conn();
    let today = NaiveDate::from_ymd_opt(2026, 11, 18).unwrap(); // Wednesday

    // Today (2026-11-18)
    upsert_daily_usage_stats_conn(
        &conn,
        "dev-1",
        "2026-11-18",
        FEATURE_KIND_DICTATION,
        "macos",
        "com.todesktop.cursor",
        "Cursor",
        3,
        300,
        15000,
        2,
        "2026-11-18T10:00:00Z",
    )
    .unwrap();
    // Earlier this week (Monday 2026-11-16)
    upsert_daily_usage_stats_conn(
        &conn,
        "dev-1",
        "2026-11-16",
        FEATURE_KIND_DICTATION,
        "macos",
        "com.tencent.xinWeChat",
        "微信",
        4,
        200,
        10000,
        4,
        "2026-11-16T08:00:00Z",
    )
    .unwrap();
    // Earlier this month (2026-11-02)
    upsert_daily_usage_stats_conn(
        &conn,
        "dev-1",
        "2026-11-02",
        FEATURE_KIND_DICTATION,
        "macos",
        "com.todesktop.cursor",
        "Cursor App",
        2,
        100,
        5000,
        1,
        "2026-11-02T08:00:00Z",
    )
    .unwrap();
    // Last month (2026-10-15) + untracked + another device
    upsert_daily_usage_stats_conn(
        &conn,
        "dev-1",
        "2026-10-15",
        FEATURE_KIND_DICTATION,
        "",
        UNTRACKED_APP_KEY,
        "",
        5,
        500,
        20000,
        3,
        "2026-10-15T08:00:00Z",
    )
    .unwrap();
    upsert_daily_usage_stats_conn(
        &conn,
        "dev-2",
        "2026-11-18",
        FEATURE_KIND_DICTATION,
        "windows",
        "code.exe",
        "Code",
        99,
        9999,
        99999,
        99,
        "2026-11-18T10:00:00Z",
    )
    .unwrap();

    let local_apps = |range| {
        get_app_usage_stats_scoped_in(&conn, "dev-1", OverviewScope::Local, range, today).unwrap()
    };
    let today_stats = local_apps(AppUsageRange::Today);
    assert_eq!(today_stats.len(), 1);
    assert_eq!(today_stats[0].app_key, "com.todesktop.cursor");
    assert_eq!(today_stats[0].usage_count, 3);

    let week_stats = local_apps(AppUsageRange::Week);
    assert_eq!(week_stats.len(), 2);
    assert_eq!(week_stats[0].app_key, "com.tencent.xinWeChat");
    assert_eq!(week_stats[1].app_key, "com.todesktop.cursor");

    let all_stats = local_apps(AppUsageRange::All);
    assert_eq!(all_stats.len(), 2);
    assert_eq!(all_stats[0].app_key, "com.todesktop.cursor");
    assert_eq!(all_stats[0].usage_count, 5);
    assert_eq!(all_stats[0].total_characters, 400);
    // Latest timestamped display name wins.
    assert_eq!(all_stats[0].app_name, "Cursor");
}

#[test]
fn all_devices_group_apps_by_platform_and_keep_legacy_totals_undated() {
    let conn = daily_stats_conn();
    let today = NaiveDate::from_ymd_opt(2026, 11, 18).unwrap();
    conn.execute_batch(
        "UPDATE usage_stats SET total_recording_count = 99;
         INSERT INTO device_usage_stats (device_id, total_recording_count, tts_read_count)
         VALUES ('a', 2, 1), ('b', 7, 2);
         INSERT INTO sync_legacy_baseline (space_id, recording_count, tts_read_count, created_at)
         VALUES ('old', 5, 4, '2026-11-01');
         INSERT INTO daily_usage_stats (device_id, local_date, feature_kind, platform, app_key,
             app_name, usage_count, last_used_at) VALUES
         ('a', '2026-11-18', 'dictation', 'macos', 'editor', 'Old', 2, '2026-11-18T10:00:00Z'),
         ('b', '2026-11-18', 'dictation', 'macos', 'editor', 'Editor', 3, '2026-11-18T11:00:00Z'),
         ('b', '2026-11-18', 'dictation', 'windows', 'editor', 'Editor', 4, '2026-11-18T12:00:00Z');",
    )
    .unwrap();
    set_summary_count_in(&conn, "a", 1).unwrap();
    set_summary_count_in(&conn, "b", 2).unwrap();
    let apps = |id, scope| {
        get_app_usage_stats_scoped_in(&conn, id, scope, AppUsageRange::Month, today).unwrap()
    };
    let all = apps("a", OverviewScope::All);
    assert_eq!(all.len(), 2);
    assert_eq!((all[0].platform.as_str(), all[0].usage_count), ("macos", 5));
    assert_eq!(
        (all[1].platform.as_str(), all[1].usage_count),
        ("windows", 4)
    );
    assert!(all.iter().all(|app| app.app_name == "Editor"));
    assert_eq!(apps("a", OverviewScope::Local)[0].usage_count, 2);
    assert!(apps("empty", OverviewScope::Local).is_empty());

    let activity = get_daily_activity_scoped_in(&conn, "a", OverviewScope::All, today).unwrap();
    assert_eq!(activity.days.len(), 1);
    assert_eq!(activity.days[0].usage_count, 9);
    assert_eq!((activity.prior_count, activity.undated_count), (0, 5));
    let totals = get_overview_usage_stats_in(&conn, "a", OverviewScope::All).unwrap();
    assert_eq!(totals.total_recording_count, 14);
    assert_eq!((totals.tts.read_count, totals.tts.summary_count), (7, 3));
}

#[test]
fn daily_activity_includes_untracked_and_prior_baseline() {
    let conn = daily_stats_conn();
    let today = NaiveDate::from_ymd_opt(2026, 11, 18).unwrap();

    upsert_daily_usage_stats_conn(
        &conn,
        "dev-1",
        "2024-01-10",
        FEATURE_KIND_DICTATION,
        "",
        UNTRACKED_APP_KEY,
        "",
        10,
        1000,
        40000,
        8,
        "2024-01-10T10:00:00Z",
    )
    .unwrap();
    upsert_daily_usage_stats_conn(
        &conn,
        "dev-1",
        "2026-11-18",
        FEATURE_KIND_DICTATION,
        "macos",
        "com.tencent.xinWeChat",
        "微信",
        2,
        250,
        9000,
        2,
        "2026-11-18T10:00:00Z",
    )
    .unwrap();
    upsert_daily_usage_stats_conn(
        &conn,
        "dev-1",
        "2026-11-18",
        FEATURE_KIND_DICTATION,
        "",
        UNTRACKED_APP_KEY,
        "",
        1,
        50,
        1000,
        0,
        "2026-11-18T11:00:00Z",
    )
    .unwrap();

    let activity =
        get_daily_activity_scoped_in(&conn, "dev-1", OverviewScope::Local, today).unwrap();
    assert_eq!(activity.end_date, "2026-11-18");
    assert_eq!(activity.prior_count, 10);
    assert_eq!(activity.prior_characters, 1000);
    assert_eq!(activity.days.len(), 1);
    assert_eq!(activity.days[0].local_date, "2026-11-18");
    assert_eq!(activity.days[0].usage_count, 3);
    assert_eq!(activity.days[0].total_characters, 300);
    assert_eq!(activity.undated_count, 0);

    // When retention pruned older history rows before backfill, `device_usage_stats`
    // preserves the true lifetime total (e.g. 50 uses / 5000 chars vs 3 uses / 300 chars in window).
    conn.execute(
        "INSERT INTO device_usage_stats (device_id, total_recording_count, total_characters, total_duration_ms)
         VALUES ('dev-1', 50, 5000, 120000)",
        [],
    )
    .unwrap();
    let reconciled =
        get_daily_activity_scoped_in(&conn, "dev-1", OverviewScope::Local, today).unwrap();
    assert_eq!(reconciled.prior_count, 10);
    assert_eq!(reconciled.prior_characters, 1000);
    assert_eq!(reconciled.prior_duration_ms, 40000);
    assert_eq!(reconciled.undated_count, 37);
    assert_eq!(reconciled.undated_characters, 3700);
    assert_eq!(reconciled.undated_duration_ms, 70000);
}

#[test]
fn daily_activity_does_not_backdate_retention_gaps() {
    let conn = daily_stats_conn();
    conn.execute_batch(
        "INSERT INTO device_usage_stats (device_id, total_recording_count, total_characters, total_duration_ms)
         VALUES ('dev-local', 100, 10000, 100000);"
    ).unwrap();
    upsert_daily_usage_stats_conn(
        &conn,
        "dev-local",
        "2026-11-16",
        FEATURE_KIND_DICTATION,
        "",
        UNTRACKED_APP_KEY,
        "",
        10,
        1000,
        10000,
        0,
        "2026-11-16T00:00:00Z",
    )
    .unwrap();
    let today = NaiveDate::from_ymd_opt(2026, 11, 16).unwrap();
    let activity =
        get_daily_activity_scoped_in(&conn, "dev-local", OverviewScope::Local, today).unwrap();
    assert_eq!(
        (
            activity.prior_count,
            activity.prior_characters,
            activity.prior_duration_ms
        ),
        (0, 0, 0)
    );
    assert_eq!(
        (
            activity.undated_count,
            activity.undated_characters,
            activity.undated_duration_ms
        ),
        (90, 9000, 90000)
    );

    conn.execute("UPDATE device_usage_stats SET total_recording_count = 0, total_characters = 0, total_duration_ms = 0", []).unwrap();
    let activity =
        get_daily_activity_scoped_in(&conn, "dev-local", OverviewScope::Local, today).unwrap();
    assert_eq!(
        (
            activity.undated_count,
            activity.undated_characters,
            activity.undated_duration_ms
        ),
        (0, 0, 0)
    );
    assert_eq!(activity.days[0].total_characters, 1000);
}

#[test]
fn app_and_model_backfills_group_the_same_local_days_and_device() {
    use chrono::TimeZone;
    let conn = daily_stats_conn();
    conn.execute_batch(
        "DELETE FROM user_config;
         INSERT INTO user_config VALUES ('sync_device_id', 'old-device');",
    )
    .unwrap();
    let midnight = Local.with_ymd_and_hms(2026, 3, 1, 0, 0, 0).unwrap();
    let before = (midnight - Duration::seconds(1))
        .with_timezone(&Utc)
        .to_rfc3339();
    let after = midnight.with_timezone(&Utc).to_rfc3339();
    conn.execute(
        "INSERT INTO history_record(id, timestamp, text, mode, duration_ms, source_device_id)
         VALUES ('before', ?1, '甲', 'raw', 10, NULL),
                ('after', ?2, '乙', 'raw', 10, 'old-device'),
                ('remote', ?1, '丙', 'raw', 10, 'remote'),
                ('bad', 'invalid', '丁', 'raw', 10, 'old-device')",
        params![before, format!(" {after} ")],
    )
    .unwrap();

    migrate_to_v1(&conn).unwrap();
    migrate_to_v1(&conn).unwrap();
    for table in ["daily_usage_stats", "daily_model_usage_stats"] {
        let mut stmt = conn
            .prepare(&format!(
                "SELECT local_date, device_id, usage_count FROM {table} ORDER BY local_date"
            ))
            .unwrap();
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let expected =
            ["2026-02-28", "2026-03-01"].map(|d| (d.to_string(), "old-device".to_string(), 1));
        assert_eq!(rows, expected, "{table}");
    }
}

#[test]
fn device_totals_use_selected_columns_and_keep_invalid_nulls_visible() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE user_config(key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE device_usage_stats (
             device_id TEXT PRIMARY KEY, tts_characters, tts_llm_count, total_characters,
             tts_translate_count, total_duration_ms, tts_duration_ms, total_recording_count,
             llm_correction_count, tts_read_count
         );
         INSERT INTO device_usage_stats VALUES ('a', 7, 9, 2, 6, 1, 8, 4, 3, 5);
         INSERT INTO device_usage_stats (device_id) VALUES ('broken');
         INSERT INTO user_config VALUES ('tts.summary.a','10'), ('tts.summary.b','42');",
    )
    .unwrap();
    let local = |id| get_overview_usage_stats_in(&conn, id, OverviewScope::Local);
    assert_eq!(local("missing").unwrap().total_duration_ms, 0);
    assert!(matches!(local("broken"), Err(StorageError::QueryFailed(_))));
    for stats in [
        local("a").unwrap(),
        get_local_usage_stats_conn(&conn, "a").unwrap(),
    ] {
        let tts = stats.tts;
        assert_eq!(
            [
                stats.total_duration_ms,
                stats.total_characters,
                stats.llm_correction_count,
                stats.total_recording_count,
                tts.read_count,
                tts.translate_count,
                tts.characters,
                tts.duration_ms,
                tts.llm_count,
                tts.summary_count
            ],
            [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]
        );
    }
}

#[test]
fn migrate_daily_usage_stats_backfills_once_and_skips_failures_and_reads() {
    let conn = daily_stats_conn();
    // Simulate a device whose history predates the first daily backfill.
    conn.execute(
        "DELETE FROM user_config WHERE key = ?1",
        [DAILY_USAGE_BACKFILL_KEY],
    )
    .unwrap();
    conn.execute_batch(
        "UPDATE user_config SET value = 'dev-local' WHERE key = 'sync_device_id';
         INSERT INTO history_record (id, timestamp, text, duration_ms, llm_invoked, mode, error_code, source_device_id) VALUES
         ('ok1', '2026-11-15T10:00:00Z', 'hello', 1000, 1, 'assistant_raw', 0, 'dev-local'),
         ('ok_legacy', '2026-11-15T10:02:00Z', 'legacy', 800, 0, 'assistant_raw', 0, NULL),
         ('remote1', '2026-11-15T10:03:00Z', 'remote', 900, 1, 'assistant_raw', 0, 'dev-other'),
         ('read1', '2026-11-15T10:05:00Z', 'skip read', 0, 1, 'translate_read', 0, 'dev-local'),
         ('fail1', '2026-11-15T10:10:00Z', '', 500, 0, 'assistant_raw', 1, 'dev-local');",
    )
    .unwrap();

    migrate_daily_usage_stats(&conn).unwrap();
    migrate_daily_usage_stats(&conn).unwrap();

    let count: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(usage_count), 0) FROM daily_usage_stats WHERE device_id = 'dev-local'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 2);
    let remote_count: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(usage_count), 0) FROM daily_usage_stats WHERE device_id = 'dev-other'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(remote_count, 0);
}

#[test]
fn device_stats_seed_excludes_reads_and_failures_and_preserves_prior_history_on_new_write() {
    let conn = daily_stats_conn();
    conn.execute_batch(
        "INSERT INTO history_record (id, timestamp, text, duration_ms, llm_invoked, mode, error_code, source_device_id) VALUES
         ('old-ok', '2026-11-15T10:00:00Z', 'abc', 1000, 1, 'assistant_raw', 0, 'device-a'),
         ('old-read', '2026-11-15T10:05:00Z', 'ignored read', 0, 1, 'translate_read', 0, 'device-a'),
         ('old-fail', '2026-11-15T10:10:00Z', 'ignored fail', 500, 0, 'assistant_raw', 1, 'device-a'),
         ('old-remote', '2026-11-15T10:15:00Z', 'ignored remote', 700, 1, 'assistant_raw', 0, 'device-b');",
    )
    .unwrap();

    let mut new_rec = recording("new-ok"); // text="hello" (5 chars), duration_ms=1200, llm_invoked=true
    new_rec.source_device_id = Some("device-a".into());
    assert!(insert_local_history_record_in(&conn, &new_rec).unwrap());

    let totals: (i64, i64, i64, i64) = conn
        .query_row(
            "SELECT total_recording_count, total_characters, total_duration_ms, llm_correction_count
             FROM device_usage_stats WHERE device_id = 'device-a'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    // old-ok (1, 3, 1000, 1) + new-ok (1, 5, 1200, 1) = (2, 8, 2200, 2)
    assert_eq!(totals, (2, 8, 2200, 2));
}

#[test]
fn summary_preserves_overview_on_an_unpaired_database() {
    let conn = Connection::open_in_memory().unwrap();
    migrate_to_v1(&conn).unwrap();
    write_user_version(&conn, 1).unwrap();
    conn.execute_batch(
        "UPDATE usage_stats SET total_recording_count=18, tts_read_count=6, tts_translate_count=4;
         INSERT INTO device_usage_stats(device_id,total_recording_count,tts_read_count,tts_translate_count)
         VALUES('local',12,3,2);",
    ).unwrap();
    migrate_schema(&conn).unwrap();
    let overview = |scope| get_overview_usage_stats_in(&conn, "local", scope).unwrap();
    let all = overview(OverviewScope::All);
    assert_eq!(
        (
            all.total_recording_count,
            all.tts.read_count,
            all.tts.translate_count
        ),
        (18, 6, 4)
    );
    assert_eq!(all.tts.summary_count, 0);

    let delta = TtsCounters {
        summary_count: 1,
        characters: 55,
        llm_count: 3,
        ..Default::default()
    };
    for i in 1..=2 {
        record_tts_usage_in(&conn, "local", &delta).unwrap();
        let totals = overview(OverviewScope::Local).tts;
        assert_eq!(
            (totals.summary_count, totals.characters, totals.llm_count),
            (i, 55 * i, 3 * i)
        );
        assert_eq!(overview(OverviewScope::All).tts.summary_count, i);
    }
    let local = get_local_usage_stats_conn(&conn, "local").unwrap();
    assert_eq!(
        (
            local.total_recording_count,
            local.tts.read_count,
            local.tts.translate_count
        ),
        (12, 3, 2)
    );
    assert_eq!(local.tts.summary_count, 2);
    assert_eq!(overview(OverviewScope::Local).tts.summary_count, 2);
    assert_eq!(read_user_version(&conn).unwrap(), CURRENT_SCHEMA_VERSION);
}

#[test]
fn existing_columns_follow_sqlite_identifier_case_and_keep_their_values() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE post_edit_record (MANUAL INTEGER NOT NULL, id TEXT PRIMARY KEY);
         INSERT INTO post_edit_record VALUES (1, 'old');",
    )
    .unwrap();
    ensure_column(
        &conn,
        "post_edit_record",
        "manual",
        "INTEGER NOT NULL DEFAULT 0",
    )
    .unwrap();
    let manual: i64 = conn
        .query_row("SELECT manual FROM post_edit_record", [], |r| r.get(0))
        .unwrap();
    assert_eq!(manual, 1);
}

#[test]
fn a_rejected_column_reports_its_target_and_allows_migration_retry() {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};

    let mut conn = Connection::open_in_memory().unwrap();
    conn.authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
        AuthAction::AlterTable {
            table_name: "post_edit_record",
            ..
        } => Authorization::Deny,
        _ => Authorization::Allow,
    }))
    .unwrap();
    let err = migrate_schema(&conn).unwrap_err();
    assert_eq!(read_user_version(&conn).unwrap(), 0);
    assert!(
        matches!(err, StorageError::QueryFailed(ref msg) if msg.contains("post_edit_record.manual")),
        "{err}"
    );

    conn.authorizer(None::<fn(AuthContext<'_>) -> Authorization>)
        .unwrap();
    migrate_schema(&conn).unwrap();
    assert_eq!(read_user_version(&conn).unwrap(), CURRENT_SCHEMA_VERSION);
    conn.prepare("SELECT manual FROM post_edit_record").unwrap();
    conn.prepare("SELECT retry_at_ms FROM sync_spaces").unwrap();
}

#[test]
fn schema_migration_upgrades_legacy_db_and_respects_user_version() {
    let conn = Connection::open_in_memory().unwrap();
    // Simulate a legacy pre-versioned database (`user_version == 0`) with a
    // minimal old history row so we verify upgrade + backfill + version bump.
    conn.execute_batch(
        "CREATE TABLE history_record (
             id TEXT PRIMARY KEY,
             timestamp TEXT NOT NULL,
             text TEXT NOT NULL,
             ai_correction_applied INTEGER DEFAULT 0,
             mode TEXT NOT NULL,
             duration_ms INTEGER NOT NULL,
             error_code INTEGER DEFAULT 0
         );
         INSERT INTO history_record (id, timestamp, text, mode, duration_ms, error_code)
         VALUES ('legacy-1', '2026-04-01T10:00:00Z', 'hello', 'push_to_talk', 1500, 0);",
    )
    .unwrap();
    assert_eq!(read_user_version(&conn).unwrap(), 0);

    migrate_schema(&conn).unwrap();
    assert_eq!(read_user_version(&conn).unwrap(), CURRENT_SCHEMA_VERSION);

    let recording_count: i64 = conn
        .query_row(
            "SELECT total_recording_count FROM usage_stats WHERE id = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(recording_count, 1);

    let id = get_or_create_device_id_conn(&conn).unwrap();
    let local = || get_overview_usage_stats_in(&conn, &id, OverviewScope::Local).unwrap();
    assert_eq!(local().total_recording_count, 0);
    let seeded = get_local_usage_stats_conn(&conn, &id).unwrap();
    assert_eq!(
        (seeded.total_recording_count, seeded.total_characters),
        (1, 5)
    );
    assert_eq!(local().total_recording_count, 1);
    let today = NaiveDate::from_ymd_opt(2026, 4, 3).unwrap();
    for scope in [OverviewScope::Local, OverviewScope::All] {
        let activity = get_daily_activity_scoped_in(&conn, &id, scope, today).unwrap();
        assert_eq!(activity.days.len(), 1);
        assert_eq!(activity.days[0].usage_count, 1);
        assert_eq!(activity.undated_count, 0);
    }

    // Second run hits the fast path cleanly without altering user_version.
    migrate_schema(&conn).unwrap();
    assert_eq!(read_user_version(&conn).unwrap(), CURRENT_SCHEMA_VERSION);

    // Downgrade guard: a database from a newer app version is rejected
    // rather than opened for writes, and its user_version stays intact.
    let future_version = CURRENT_SCHEMA_VERSION + 1;
    write_user_version(&conn, future_version).unwrap();
    let err = migrate_schema(&conn).unwrap_err();
    assert!(matches!(err, StorageError::ConnectionFailed(_)));
    assert_eq!(read_user_version(&conn).unwrap(), future_version);
}

#[test]
fn ambiguous_custom_credentials_are_never_merged() {
    use serde_json::json;
    let endpoint = |id: &str, key: &str| {
        json!({
            "id":id, "name":"Team", "apiKey":key, "baseUrl":"https://example.test", "model":"model", "apiMode":"responses"
        })
    };
    let data =
        |id: &str| json!({"llmCustomEndpoints":[endpoint("first","one"), endpoint(id,"two")]});
    assert!(decode_settings(data("first")).is_err());
    assert!(decode_settings(data("")).is_err());
    let settings = decode_settings(data("second")).unwrap();
    let restored =
        decode_settings(serde_json::to_value(settings.packed_settings()).unwrap()).unwrap();
    assert_eq!(restored.services.get("first").unwrap().access.key, "one");
    assert_eq!(restored.services.get("second").unwrap().access.key, "two");
    let config = crate::llm::build_llm_config_for_key(&restored, "custom:second");
    assert_eq!(
        crate::llm::model_label(&restored, &config),
        "Custom / model"
    );
}

#[test]
fn service_upgrade_preserves_old_routes_and_creates_a_standalone_snapshot() {
    use crate::settings::services::Task;
    for version in [0, 1] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("legacy.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
        migrate_to_v1(&conn).unwrap();
        write_user_version(&conn, version).unwrap();
        let old = AppSettings {
            gemini_api_key: "speech-only-fixture".into(),
            llm_gemini_api_key: "gemini-model-fixture".into(),
            llm_provider_type: "gemini".into(),
            llm_openai_api_key: "shared-openai-fixture".into(),
            openai_asr_api_key: "shared-openai-fixture".into(),
            tts_llm_provider_key: "openai".into(),
            llm_openai_model: "archived-model".into(),
            llm_openai_reasoning_effort: Some("server_default".into()),
            tencent_asr_secret_id: "partial-id".into(),
            tts_summary_prompt_template: Some("custom {{DETAIL}}".into()),
            ..Default::default()
        };
        let original = serde_json::to_string(&old).unwrap();
        set_user_config_value_in(&conn, "app_settings", &original).unwrap();
        migrate_schema(&conn).unwrap();
        let snapshot = Connection::open(upgrade_snapshot(&path)).unwrap();
        assert_eq!(read_user_version(&snapshot).unwrap(), version);
        assert_eq!(
            get_user_config_value_in(&snapshot, "app_settings")
                .unwrap()
                .unwrap(),
            original
        );
        let blob = get_user_config_value_in(&conn, "app_settings")
            .unwrap()
            .unwrap();
        assert_eq!(blob.matches("shared-openai-fixture").count(), 1);
        let s = read_settings_for_update(&conn).unwrap();
        assert_eq!(s.services.accounts.len(), 4);
        assert_eq!(s.gemini_api_key, old.gemini_api_key);
        assert_eq!(s.speech_key("tts:gemini"), old.gemini_api_key);
        assert_eq!(s.tencent_asr_secret_id, old.tencent_asr_secret_id);
        assert_eq!(
            s.tts_summary_prompt_template,
            old.tts_summary_prompt_template
        );
        assert_eq!(s.services.tasks.len(), 3);
        for task in Task::READING {
            let v = s.task_settings(task).unwrap();
            assert_eq!(v.llm_openai_api_key, old.llm_openai_api_key);
            assert_eq!(v.llm_openai_model, old.llm_openai_model);
            assert_eq!(
                v.llm_openai_reasoning_effort,
                old.llm_openai_reasoning_effort
            );
        }
        let writes = conn.total_changes();
        migrate_schema(&conn).unwrap();
        assert_eq!(conn.total_changes(), writes);
        assert_eq!(load_settings_from_path(&path).unwrap().services, s.services);
    }
}

#[test]
fn malformed_or_interrupted_upgrade_does_not_commit_a_version_or_empty_registry() {
    let conn = setup_conn();
    write_user_version(&conn, 1).unwrap();
    for blob in ["invalid", "{\"llmOpenaiApiKey\":\"fixture\"}"] {
        set_user_config_value_in(&conn, "app_settings", blob).unwrap();
        conn.execute_batch("CREATE TRIGGER fail_registry BEFORE UPDATE ON user_config BEGIN SELECT RAISE(ABORT,'interrupted'); END;").unwrap();
        assert!(migrate_schema(&conn).is_err());
        assert_eq!(read_user_version(&conn).unwrap(), 1);
        assert_eq!(
            get_user_config_value_in(&conn, "app_settings")
                .unwrap()
                .unwrap(),
            blob
        );
        conn.execute_batch("DROP TRIGGER fail_registry;").unwrap();
    }
    migrate_schema(&conn).unwrap();
    assert_eq!(
        read_settings_for_update(&conn).unwrap().llm_openai_api_key,
        "fixture"
    );
}

#[test]
fn v2_split_bailian_preserves_active_adapter_pins_and_preferences() {
    use crate::settings::services::{Account, BAILIAN, Task};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("voicex.db");
    let conn = Connection::open(&path).unwrap();
    migrate_to_v1(&conn).unwrap();
    write_user_version(&conn, 2).unwrap();
    let mut s = AppSettings {
        asr_provider_type: "qwen".into(),
        llm_provider_type: "qwen".into(),
        tts_provider_type: "aliyun".into(),
        qwen_asr_vocabulary_id: "vocabulary".into(),
        ..Default::default()
    };
    let mut a = Account::new("asr:funasr");
    let mut b = Account::new("asr:qwen");
    a.access.key = "test-only-legacy-bailian".into();
    b.access.key = a.access.key.clone();
    b.access.target = a.access.target.clone();
    b.access.project = "workspace".into();
    let first = a.id.clone();
    let second = b.id.clone();
    s.services.accounts = vec![a, b];
    s.services.revision = 2;
    for route in ["asr:funasr", "llm:qwen", "tts:aliyun"] {
        s.services.bindings.insert(route.into(), first.clone());
    }
    s.services
        .bindings
        .insert("asr:qwen".into(), second.clone());
    s.hydrate_services().unwrap();
    let m = s.default_model();
    s.services.pin(Task::Translate, Some(m.clone()));
    s.services.remember(None, m);
    s.services
        .preferences
        .insert(format!("tts:aliyun/{first}"), Default::default());
    let old = serde_json::to_string(&s.packed_settings()).unwrap();
    set_user_config_value_in(&conn, "app_settings", &old).unwrap();
    migrate_schema(&conn).unwrap();
    let after = read_settings_for_update(&conn).unwrap();
    assert_eq!(after.services.accounts.len(), 1);
    assert_eq!(after.services.accounts[0].slot, BAILIAN);
    assert_eq!(after.services.tasks[&Task::Translate].account, second);
    assert_eq!(after.services.memory[0].1.account, second);
    assert!(
        after
            .services
            .preferences
            .contains_key(&format!("tts:aliyun/{second}"))
    );
    for route in ["asr:qwen", "asr:funasr", "llm:qwen", "tts:aliyun"] {
        assert_eq!(after.services.bindings[route], second);
        assert_eq!(after.access(route), s.access(route));
    }
    assert_eq!(after.qwen_asr_vocabulary_id, s.qwen_asr_vocabulary_id);
    assert_eq!(after.qwen_asr_model, s.qwen_asr_model);
    assert_eq!(after.aliyun_tts_model, s.aliyun_tts_model);
    assert_eq!(
        get_user_config_value_in(&conn, "app_settings")
            .unwrap()
            .unwrap()
            .matches("test-only-legacy-bailian")
            .count(),
        1
    );
    assert_eq!(
        read_user_version(&Connection::open(path.with_extension("pre-bailian.sqlite3")).unwrap())
            .unwrap(),
        2
    );
    migrate_schema(&conn).unwrap();
    assert_eq!(
        read_settings_for_update(&conn).unwrap().services,
        after.services
    );
}
