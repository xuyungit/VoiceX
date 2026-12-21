use super::*;

fn open_test_db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        r#"
        CREATE TABLE history_record (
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
            llm_model_name TEXT,
            edited_text TEXT,
            edit_source TEXT,
            edited_at TEXT,
            target_app_platform TEXT,
            target_app_key TEXT,
            target_app_name TEXT
        );
        CREATE TABLE usage_stats (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            total_duration_ms INTEGER DEFAULT 0,
            total_characters INTEGER DEFAULT 0,
            llm_correction_count INTEGER DEFAULT 0,
            last_updated TEXT,
            total_recording_count INTEGER DEFAULT 0,
            tts_read_count INTEGER DEFAULT 0,
            tts_translate_count INTEGER DEFAULT 0,
            tts_characters INTEGER DEFAULT 0,
            tts_duration_ms INTEGER DEFAULT 0,
            tts_llm_count INTEGER DEFAULT 0
        );
        INSERT INTO usage_stats (id) VALUES (1);
        CREATE TABLE device_usage_stats (
            device_id TEXT PRIMARY KEY,
            total_duration_ms INTEGER DEFAULT 0,
            total_characters INTEGER DEFAULT 0,
            llm_correction_count INTEGER DEFAULT 0,
            last_updated TEXT,
            total_recording_count INTEGER DEFAULT 0,
            tts_read_count INTEGER DEFAULT 0,
            tts_translate_count INTEGER DEFAULT 0,
            tts_characters INTEGER DEFAULT 0,
            tts_duration_ms INTEGER DEFAULT 0,
            tts_llm_count INTEGER DEFAULT 0
        );
        CREATE TABLE daily_usage_stats (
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
        CREATE TABLE user_config (key TEXT PRIMARY KEY, value TEXT NOT NULL);
        CREATE TABLE device_registry (device_id TEXT PRIMARY KEY, device_name TEXT NOT NULL, updated_at TEXT NOT NULL);
        "#,
    )
    .unwrap();
    crate::storage::edits::create_schema(&conn).unwrap();
    conn.execute(
        "INSERT INTO user_config (key, value) VALUES ('sync_device_id', 'mac-dev')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO device_usage_stats (device_id, total_recording_count, total_characters, total_duration_ms, llm_correction_count)
         VALUES ('mac-dev', 1, 5, 1000, 1)",
        [],
    )
    .unwrap();
    init_schema(&conn).unwrap();
    conn
}

fn sample_record(id: &str) -> HistoryRecord {
    HistoryRecord {
        id: id.to_string(),
        timestamp: "2026-11-24T12:00:00Z".to_string(),
        text: "hello".to_string(),
        original_text: Some("helo".to_string()),
        ai_correction_applied: true,
        llm_invoked: true,
        mode: "assistant_hands_free".to_string(),
        duration_ms: 1000,
        audio_path: None,
        is_final: true,
        error_code: 0,
        error_message: None,
        source_device_id: Some("mac-dev".to_string()),
        source_device_name: None,
        asr_model_name: Some("Qwen / flash".to_string()),
        llm_model_name: Some("DeepSeek / flash".to_string()),
        edited_text: None,
        target_app_platform: Some("macos".to_string()),
        target_app_key: Some("com.apple.Notes".to_string()),
        target_app_name: Some("Notes".to_string()),
        has_edit_conflict: false,
        active_edit_id: None,
    }
}

#[test]
fn transactional_local_insert_updates_model_stats_shards_and_outbox() {
    let conn = open_test_db();
    upsert_sync_space_tx(
        &conn,
        "selfhost:srv:acc",
        "selfhost",
        "http://127.0.0.1:8787",
        "srv",
        "acc",
        "mac-dev",
        true,
        true,
        None,
        true,
    )
    .unwrap();

    let rec = sample_record("rec-1");
    conn.execute(
        "INSERT INTO history_record (id, timestamp, text, mode, duration_ms, source_device_id, asr_model_name, llm_model_name, llm_invoked, ai_correction_applied)
         VALUES (?1, ?2, ?3, ?4, ?5, 'mac-dev', ?6, ?7, 1, 1)",
        params![rec.id, rec.timestamp, rec.text, rec.mode, rec.duration_ms, rec.asr_model_name, rec.llm_model_name],
    )
    .unwrap();
    on_local_history_inserted_tx(&conn, &rec, "2026-11-24").unwrap();

    let rev_totals: i64 = conn
        .query_row(
            "SELECT local_revision FROM sync_stats_shards WHERE shard_key = 'totals'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let rev_month: i64 = conn
        .query_row(
            "SELECT local_revision FROM sync_stats_shards WHERE shard_key = 'daily:2026-11'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let outbox_cnt: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sync_outbox_ops WHERE op_id = 'create:rec-1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rev_totals, 1);
    assert_eq!(rev_month, 1);
    assert_eq!(outbox_cnt, 1);

    let models = get_model_usage_stats_scoped_in(
        &conn,
        "mac-dev",
        OverviewScope::Local,
        AppUsageRange::All,
        NaiveDate::from_ymd_opt(2026, 11, 24).unwrap(),
    )
    .unwrap();
    assert_eq!(models.asr_models.len(), 1);
    assert_eq!(models.asr_models[0].model_name, "Qwen / flash");
    assert_eq!(models.llm_models.len(), 1);
    assert_eq!(models.llm_models[0].model_name, "DeepSeek / flash");
}

#[test]
fn stats_only_device_never_enqueues_history_create_or_edits() {
    let conn = open_test_db();
    upsert_sync_space_tx(
        &conn,
        "selfhost:srv:acc",
        "selfhost",
        "http://127.0.0.1:8787",
        "srv",
        "acc",
        "mac-dev",
        false,
        false,
        None,
        true,
    )
    .unwrap();

    let rec = sample_record("rec-private");
    conn.execute(
        "INSERT INTO history_record (id, timestamp, text, mode, duration_ms, source_device_id)
         VALUES (?1, ?2, ?3, ?4, ?5, 'mac-dev')",
        params![rec.id, rec.timestamp, rec.text, rec.mode, rec.duration_ms],
    )
    .unwrap();
    on_local_history_inserted_tx(&conn, &rec, "2026-11-24").unwrap();
    on_local_edit_applied_tx(
        &conn,
        "rec-private",
        "ed-1",
        EditKind::Manual,
        Some("edited"),
        "2026-11-24T12:01:00Z",
        None,
    )
    .unwrap();

    let outbox_cnt: i64 = conn
        .query_row("SELECT COUNT(*) FROM sync_outbox_ops", [], |r| r.get(0))
        .unwrap();
    assert_eq!(outbox_cnt, 0);
}

#[test]
fn remote_stats_revision_101_then_100_keeps_101_and_aggregates_all_vs_local() {
    let conn = open_test_db();
    upsert_sync_space_tx(
        &conn,
        "selfhost:srv:acc",
        "selfhost",
        "http://127.0.0.1:8787",
        "srv",
        "acc",
        "mac-dev",
        false,
        false,
        None,
        true,
    )
    .unwrap();

    let rev101 = StatsTotalsPayload {
        schema: PAYLOAD_SCHEMA_V1,
        device_id: "win-dev".to_string(),
        revision: 101,
        updated_at: "2026-11-24T12:05:00Z".to_string(),
        dictation: DictationTotalsPayload {
            recording_count: 101,
            total_characters: 5050,
            total_duration_ms: 90000,
            llm_invoked_count: 90,
            ai_correction_count: 80,
        },
        tts: TtsTotalsPayload {
            read_count: 3,
            translate_count: 1,
            summary_count: 2,
            characters: 400,
            duration_ms: 12000,
            llm_count: 2,
        },
    };
    let rev100 = StatsTotalsPayload {
        revision: 100,
        dictation: DictationTotalsPayload {
            recording_count: 100,
            total_characters: 5000,
            ..rev101.dictation.clone()
        },
        ..rev101.clone()
    };

    assert!(apply_remote_stats_totals_tx(&conn, "selfhost:srv:acc", &rev101).unwrap());
    assert!(!apply_remote_stats_totals_tx(&conn, "selfhost:srv:acc", &rev100).unwrap());

    let all = get_overview_usage_stats_in(&conn, "mac-dev", OverviewScope::All).unwrap();
    let local = get_overview_usage_stats_in(&conn, "mac-dev", OverviewScope::Local).unwrap();
    assert_eq!(local.total_recording_count, 1);
    assert_eq!(all.total_recording_count, 102); // 1 (mac-dev) + 101 (win-dev)
    assert_eq!(all.total_characters, 5055);
    assert_eq!(all.tts.read_count, 3);
    assert_eq!(all.tts.summary_count, 2);
    assert_eq!(local.tts.summary_count, 0);
    let totals = build_local_totals_shard_in(&conn, "win-dev", 101).unwrap();
    assert_eq!(totals.tts.summary_count, 2);
    // A device may run an older client after publishing new totals.
    let mut legacy = serde_json::to_value(&rev101).unwrap();
    legacy["revision"] = serde_json::json!(102);
    legacy["tts"]
        .as_object_mut()
        .unwrap()
        .remove("summaryCount");
    let old: StatsTotalsPayload = serde_json::from_value(legacy).unwrap();
    assert_eq!(old.tts.summary_count, 0);
    assert!(apply_remote_stats_totals_tx(&conn, "selfhost:srv:acc", &old).unwrap());
    let all = get_overview_usage_stats_in(&conn, "mac-dev", OverviewScope::All).unwrap();
    assert_eq!(all.tts.summary_count, 2);
}

#[test]
fn remote_edit_before_create_and_delete_before_create_behave_deterministically() {
    let conn = open_test_db();
    upsert_sync_space_tx(
        &conn,
        "selfhost:srv:acc",
        "selfhost",
        "http://127.0.0.1:8787",
        "srv",
        "acc",
        "mac-dev",
        true,
        true,
        None,
        true,
    )
    .unwrap();

    // 1. Edit arrives before base record
    let edit_op = HistoryOpPayload::Edit(HistoryEditPayload {
        schema: PAYLOAD_SCHEMA_V1,
        edit_id: "e1".into(),
        record_id: "r-order".into(),
        source_device_id: "win-dev".into(),
        edit_kind: EditKind::Manual,
        parent_edit_ids: vec![],
        hlc: Hlc::new(2000, 0, "win-dev").unwrap().to_wire_string(),
        edited_at: "2026-11-24T12:02:00Z".into(),
        final_text: Some("edited first".into()),
        metadata: None,
    });
    assert_eq!(
        apply_remote_history_op_tx(&conn, "selfhost:srv:acc", "mac-dev", &edit_op, 0).unwrap(),
        RemoteApplyOutcome::StagedWithoutBaseRecord
    );

    let create_op = HistoryOpPayload::Create(HistoryCreatePayload {
        schema: PAYLOAD_SCHEMA_V1,
        record_id: "r-order".into(),
        source_device_id: "win-dev".into(),
        timestamp: "2026-11-24T12:00:00Z".into(),
        text: "original".into(),
        original_text: None,
        ai_correction_applied: false,
        llm_invoked: false,
        mode: "assistant_hands_free".into(),
        duration_ms: 1500,
        asr_model_name: None,
        llm_model_name: None,
        target_app_platform: None,
        target_app_key: None,
        target_app_name: None,
    });
    assert_eq!(
        apply_remote_history_op_tx(&conn, "selfhost:srv:acc", "mac-dev", &create_op, 0).unwrap(),
        RemoteApplyOutcome::Applied
    );

    let edited: Option<String> = conn
        .query_row(
            "SELECT edited_text FROM history_record WHERE id = 'r-order'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(edited.as_deref(), Some("edited first"));

    // 2. Delete arrives before create -> create is ignored forever
    let del_op = HistoryOpPayload::Delete(HistoryDeletePayload {
        schema: PAYLOAD_SCHEMA_V1,
        record_id: "r-dead".into(),
        source_device_id: "win-dev".into(),
        hlc: Hlc::new(3000, 0, "win-dev").unwrap().to_wire_string(),
        deleted_at: "2026-11-24T12:05:00Z".into(),
    });
    assert_eq!(
        apply_remote_history_op_tx(&conn, "selfhost:srv:acc", "mac-dev", &del_op, 0).unwrap(),
        RemoteApplyOutcome::Applied
    );
    let dead_create = HistoryOpPayload::Create(HistoryCreatePayload {
        record_id: "r-dead".into(),
        ..match create_op {
            HistoryOpPayload::Create(c) => c,
            _ => unreachable!(),
        }
    });
    assert_eq!(
        apply_remote_history_op_tx(&conn, "selfhost:srv:acc", "mac-dev", &dead_create, 0).unwrap(),
        RemoteApplyOutcome::IgnoredTombstoned
    );
}

#[test]
fn narrowing_scope_cancels_pending_creates_and_edits_but_keeps_deletes() {
    let conn = open_test_db();
    upsert_sync_space_tx(
        &conn,
        "selfhost:srv:acc",
        "selfhost",
        "http://127.0.0.1:8787",
        "srv",
        "acc",
        "mac-dev",
        true,
        true,
        None,
        true,
    )
    .unwrap();

    let rec1 = sample_record("r1");
    let rec2 = sample_record("r2");
    for r in [&rec1, &rec2] {
        conn.execute(
            "INSERT INTO history_record (id, timestamp, text, mode, duration_ms, source_device_id)
             VALUES (?1, ?2, ?3, ?4, ?5, 'mac-dev')",
            params![r.id, r.timestamp, r.text, r.mode, r.duration_ms],
        )
        .unwrap();
        on_local_history_inserted_tx(&conn, r, "2026-11-24").unwrap();
    }
    on_local_edit_applied_tx(
        &conn,
        "r1",
        "ed-r1",
        EditKind::Manual,
        Some("r1 edited"),
        "2026-11-24T12:01:00Z",
        None,
    )
    .unwrap();
    on_local_history_deleted_tx(&conn, "r2", true).unwrap();

    // Narrow to stats-only
    update_sync_scope_tx(&conn, "selfhost:srv:acc", false, false).unwrap();

    let ops: Vec<String> = conn
        .prepare("SELECT op_type FROM sync_outbox_ops ORDER BY op_id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(ops, vec!["history.delete".to_string()]);
}

#[test]
fn duplicate_create_and_explicit_import_preserve_private_local_edits() {
    let conn = open_test_db();
    upsert_sync_space_tx(
        &conn,
        "selfhost:srv:acc",
        "selfhost",
        "http://127.0.0.1:8787",
        "srv",
        "acc",
        "win-dev",
        true,
        false,
        None,
        true,
    )
    .unwrap();

    // Private local edit without a history_edit_versions row
    conn.execute(
        "INSERT INTO history_record (id, timestamp, text, mode, duration_ms, source_device_id, edited_text, edit_source, edited_at)
         VALUES ('r-local-edit', '2026-11-24T10:00:00Z', 'raw text', 'assistant_hands_free', 1200, 'win-dev', 'manual local fix', 'manual', '2026-11-24T10:05:00Z')",
        [],
    )
    .unwrap();

    let dup_create = HistoryOpPayload::Create(HistoryCreatePayload {
        schema: PAYLOAD_SCHEMA_V1,
        record_id: "r-local-edit".into(),
        source_device_id: "win-dev".into(),
        timestamp: "2026-11-24T10:00:00Z".into(),
        text: "raw text".into(),
        original_text: None,
        ai_correction_applied: false,
        llm_invoked: false,
        mode: "assistant_hands_free".into(),
        duration_ms: 1200,
        asr_model_name: None,
        llm_model_name: None,
        target_app_platform: None,
        target_app_key: None,
        target_app_name: None,
    });

    // Duplicate create with edits OFF must preserve edited_text and seed 1 private version
    for _ in 0..2 {
        assert_eq!(
            apply_remote_history_op_tx(&conn, "selfhost:srv:acc", "win-dev", &dup_create, 0)
                .unwrap(),
            RemoteApplyOutcome::IgnoredDuplicate
        );
        let edited: Option<String> = conn
            .query_row(
                "SELECT edited_text FROM history_record WHERE id = 'r-local-edit'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(edited.as_deref(), Some("manual local fix"));
    }

    let (ver_cnt, shared_cnt): (i64, i64) = conn
        .query_row(
            "SELECT COUNT(*), SUM(is_shared) FROM history_edit_versions WHERE record_id = 'r-local-edit'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((ver_cnt, shared_cnt), (1, 0));

    // Explicit import promotes that exact private row to shared and enqueues 1 history.edit
    update_sync_scope_tx(&conn, "selfhost:srv:acc", true, true).unwrap();
    let space = active_space_in(&conn).unwrap().unwrap();
    assert_eq!(import_existing_edits_tx(&conn, &space).unwrap(), 1);
    assert_eq!(import_existing_edits_tx(&conn, &space).unwrap(), 0); // idempotent

    let (ver_cnt_after, shared_cnt_after): (i64, i64) = conn
        .query_row(
            "SELECT COUNT(*), SUM(is_shared) FROM history_edit_versions WHERE record_id = 'r-local-edit'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((ver_cnt_after, shared_cnt_after), (1, 1));
}

#[test]
fn s1_s2_s3_s8_n1_cross_space_repair_editor_parents_audio_cleanup_and_device_times() {
    let conn = open_test_db();
    // Create space A with record r-space-a
    upsert_sync_space_tx(
        &conn,
        "space-a",
        "selfhost",
        "http://srv-a",
        "srv-a",
        "acc-a",
        "mac-dev",
        true,
        true,
        None,
        true,
    )
    .unwrap();
    let rec_a = sample_record("r-space-a");
    conn.execute(
        "INSERT INTO history_record (id, timestamp, text, mode, duration_ms, source_device_id)
         VALUES (?1, ?2, ?3, ?4, ?5, 'mac-dev')",
        params![
            rec_a.id,
            rec_a.timestamp,
            rec_a.text,
            rec_a.mode,
            rec_a.duration_ms
        ],
    )
    .unwrap();
    on_local_history_inserted_tx(&conn, &rec_a, "2026-11-24").unwrap();

    // S2: Disconnect space A -> status='disabled', last_error='err'; re-pairing must reset both!
    conn.execute(
        "UPDATE sync_spaces SET status = 'revoked', last_error = 'revoked' WHERE space_id = 'space-a'",
        [],
    )
    .unwrap();
    upsert_sync_space_tx(
        &conn,
        "space-a",
        "selfhost",
        "http://srv-a",
        "srv-a",
        "acc-a",
        "mac-dev",
        true,
        true,
        None,
        true,
    )
    .unwrap();
    let repaired = active_space_in(&conn).unwrap().unwrap();
    assert_eq!(repaired.status, "idle");
    assert_eq!(repaired.last_error, None);

    // S1: Switch active space to space B; editing/deleting/importing r-space-a must NOT enter space B outbox!
    upsert_sync_space_tx(
        &conn,
        "space-b",
        "selfhost",
        "http://srv-b",
        "srv-b",
        "acc-b",
        "mac-dev",
        true,
        true,
        None,
        true,
    )
    .unwrap();
    on_local_edit_applied_tx(
        &conn,
        "r-space-a",
        "ed-old-space",
        EditKind::Manual,
        Some("edited in space b"),
        "2026-11-24T13:00:00Z",
        None,
    )
    .unwrap();
    let space_b = active_space_in(&conn).unwrap().unwrap();
    assert_eq!(import_existing_edits_tx(&conn, &space_b).unwrap(), 0);
    on_local_history_deleted_tx(&conn, "r-space-a", true).unwrap();
    let b_ops: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sync_outbox_ops WHERE space_id = 'space-b'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(b_ops, 0);

    // S3: Explicit editor parent snapshot detects remote edit arriving while user is typing!
    let rec_b = sample_record("r-space-b");
    conn.execute(
        "INSERT INTO history_record (id, timestamp, text, mode, duration_ms, source_device_id)
         VALUES (?1, ?2, ?3, ?4, ?5, 'mac-dev')",
        params![
            rec_b.id,
            rec_b.timestamp,
            rec_b.text,
            rec_b.mode,
            rec_b.duration_ms
        ],
    )
    .unwrap();
    on_local_history_inserted_tx(&conn, &rec_b, "2026-11-24").unwrap();
    // User opens editor on unedited record (parent snapshot = [])
    // Remote edit from Windows arrives before user hits Save:
    let remote_ed = HistoryOpPayload::Edit(HistoryEditPayload {
        schema: PAYLOAD_SCHEMA_V1,
        edit_id: "ed-win-mid-draft".into(),
        record_id: "r-space-b".into(),
        source_device_id: "win-dev".into(),
        edit_kind: EditKind::Manual,
        parent_edit_ids: vec![],
        hlc: "2026-11-24T13:05:00.000Z#0000#win-dev".into(),
        edited_at: "2026-11-24T13:05:00Z".into(),
        final_text: Some("windows mid-draft text".into()),
        metadata: None,
    });
    apply_remote_history_op_tx(&conn, "space-b", "mac-dev", &remote_ed, 0).unwrap();
    // Now Mac saves with its captured empty parent snapshot -> MUST detect conflict (both recoverable)!
    on_local_edit_applied_with_parents_tx(
        &conn,
        "r-space-b",
        "ed-mac-save",
        EditKind::Manual,
        Some("mac draft text"),
        "2026-11-24T13:06:00Z",
        None,
        Some(vec![]),
    )
    .unwrap();
    let alts = list_edit_conflict_alternatives_in(&conn, "r-space-b").unwrap();
    assert_eq!(alts.len(), 1);

    // S8: Remote delete tombstone queues & deletes real local audio file on disk
    let tmp_dir = tempfile::TempDir::new().unwrap();
    let audio_file = tmp_dir.path().join("rec-b.wav");
    std::fs::write(&audio_file, b"RIFFfake").unwrap();
    conn.execute(
        "UPDATE history_record SET audio_path = ?1 WHERE id = 'r-space-b'",
        params![audio_file.to_str().unwrap()],
    )
    .unwrap();
    let remote_del = HistoryOpPayload::Delete(HistoryDeletePayload {
        schema: PAYLOAD_SCHEMA_V1,
        record_id: "r-space-b".into(),
        source_device_id: "win-dev".into(),
        hlc: "2026-11-24T13:10:00.000Z#0000#win-dev".into(),
        deleted_at: "2026-11-24T13:10:00Z".into(),
    });
    apply_remote_history_op_tx(&conn, "space-b", "mac-dev", &remote_del, 0).unwrap();
    assert!(audio_file.exists()); // Not deleted before post-commit flush
    assert_eq!(
        crate::storage::audio_delete::flush(&conn, |_| Ok(())).unwrap(),
        1
    );
    assert!(!audio_file.exists());

    // N1: apply_remote_stats_totals_tx uses payload.updated_at (not receiver clock)
    conn.execute(
        "INSERT INTO sync_devices (space_id, device_id, device_name, platform, app_version, last_synced_at, updated_at)
         VALUES ('space-b', 'win-dev', 'Win', 'windows', '0.20.0', '2026-11-20T00:00:00Z', '2026-11-20T00:00:00Z')",
        [],
    )
    .unwrap();
    apply_remote_stats_totals_tx(
        &conn,
        "space-b",
        &StatsTotalsPayload {
            schema: PAYLOAD_SCHEMA_V1,
            device_id: "win-dev".into(),
            revision: 1,
            updated_at: "2026-11-22T05:00:00Z".into(),
            dictation: DictationTotalsPayload::default(),
            tts: TtsTotalsPayload::default(),
        },
    )
    .unwrap();
    let synced_at: String = conn
        .query_row(
            "SELECT last_synced_at FROM sync_devices WHERE space_id = 'space-b' AND device_id = 'win-dev'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(synced_at, "2026-11-22T05:00:00Z");
}

#[test]
fn remote_month_merges_legacy_asr_labels_without_double_counting() {
    let conn = open_test_db();
    let raw = "qwen-audio-3.1-asr-flash-message";
    let canonical = format!("Qwen / {raw}");
    for name in [raw, raw, &canonical, "transcribe.cpp / local-id", "custom"] {
        upsert_daily_model_usage_stats_tx(
            &conn,
            "mac-dev",
            "2026-12-15",
            Some(name),
            true,
            Some("llm"),
            5,
            100,
            true,
            "2026-12-15T12:00:00Z",
        )
        .unwrap();
    }
    let mut legacy = build_local_daily_month_shard_in(&conn, "mac-dev", "2026-12", 1).unwrap();
    legacy.device_id = "win-dev".into();
    for revision in [1, 2] {
        legacy.revision = revision;
        assert!(apply_remote_stats_daily_month_tx(&conn, "space", &legacy).unwrap());
    }
    let merged = build_local_daily_month_shard_in(&conn, "win-dev", "2026-12", 2)
        .unwrap()
        .model_rows;
    assert_eq!(merged.len(), 3);
    assert!(
        merged
            .iter()
            .any(|r| r.asr_model_name == "Local / transcribe.cpp / local-id")
    );
    assert!(merged.iter().any(|r| r.asr_model_name == "custom"));
    let row = merged
        .iter()
        .find(|r| r.asr_model_name == canonical)
        .unwrap();
    assert_eq!(
        (
            row.usage_count,
            row.total_characters,
            row.total_duration_ms,
            row.ai_correction_count
        ),
        (3, 15, 300, 3)
    );
}
