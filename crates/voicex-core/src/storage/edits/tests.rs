use super::*;

fn record() -> Record {
    Record {
        id: "injection".into(),
        record_id: "source".into(),
        session_id: "session".into(),
        timestamp: timestamp(Utc::now()),
        last_observed_at: timestamp(Utc::now()),
        app_name: Some("Fixture".into()),
        original_text: "返利".into(),
        edited_text: "反力".into(),
        complete: false,
        end_reason: "focus_left".into(),
        strategy: "checkpoint_only".into(),
        range_evidence: "before_after_verified".into(),
        insertions: Some(0),
        deletions: Some(0),
        substitutions: Some(2),
        had_intermediate_changes: true,
        has_newer_unconfirmed_input: false,
        stable: true,
        composition: CompositionState::Unknown,
        source: Source::Observed,
    }
}
/// Dictations "source" and "other-source" output 返利.
fn db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE history_record (
            id TEXT PRIMARY KEY, timestamp TEXT NOT NULL, text TEXT NOT NULL, mode TEXT NOT NULL,
            edited_text TEXT, edit_source TEXT, edited_at TEXT,
            target_app_platform TEXT, target_app_key TEXT, active_edit_id TEXT
         );",
    )
    .unwrap();
    create_schema(&conn).unwrap();
    for id in ["source", "other-source"] {
        dictation(&conn, id, "assistant_raw", Utc::now());
    }
    conn
}
fn dictation(conn: &Connection, id: &str, mode: &str, at: chrono::DateTime<Utc>) {
    conn.execute(
        "INSERT INTO history_record(id,timestamp,text,mode) VALUES (?1,?2,'返利',?3)",
        params![id, at.to_rfc3339(), mode],
    )
    .unwrap();
}
fn final_text(conn: &Connection, id: &str) -> (Option<String>, Option<String>) {
    conn.query_row(
        "SELECT edited_text, edit_source FROM history_record WHERE id=?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap()
}
fn listed(conn: &Connection) -> Vec<Record> {
    list_in(conn, 100, 0)
        .unwrap()
        .into_iter()
        .map(|entry| entry.record)
        .collect()
}
fn entry(conn: &Connection, id: &str) -> Option<Record> {
    listed(conn).into_iter().find(|r| r.record_id == id)
}

#[test]
fn only_edge_whitespace_and_one_added_or_removed_period_are_hidden() {
    for (a, b) in [
        ("好的。", "好的"),
        ("  OK.\r\n", "OK"),
        ("\t反力　", "反力\n"),
        ("支座反力", " 支座反力 。 "),
    ] {
        assert!(only_spacing_or_final_period(a, b));
        assert!(only_spacing_or_final_period(b, a));
    }
    for (a, b) in [
        ("返利。", "反力"),
        ("Voice X", "VoiceX"),
        ("3.14", "314"),
        ("好。", "好！"),
        ("好。", "好."),
        ("好？", "好"),
        ("等...", "等.."),
        ("等...", "等"),
    ] {
        assert!(!only_spacing_or_final_period(a, b));
    }
}

#[test]
fn observed_formatting_keeps_final_text_without_taking_a_page_slot() {
    let conn = db();
    let now = Utc::now();
    dictation(&conn, "third", "assistant_raw", now);
    for (i, (id, edited)) in [
        ("source", "反力"),
        ("other-source", " 反力。"),
        ("third", " 返利。\n"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut edit = record();
        edit.id = format!("edit-{i}");
        edit.record_id = id.into();
        edit.timestamp = timestamp(now + Duration::seconds(i as i64));
        edit.edited_text = edited.into();
        assert!(insert(&conn, &edit).unwrap());
    }
    let page = |offset| list_in(&conn, 1, offset).unwrap();
    assert_eq!(page(0)[0].record.edited_text, " 反力。");
    assert_eq!(page(1)[0].record.record_id, "source");
    assert!(page(2).is_empty());
    assert_eq!(final_text(&conn, "third").0.as_deref(), Some(" 返利。\n"));

    apply_final_text(&conn, "third", "返利.", true, now).unwrap();
    let manual = &page(0)[0].record;
    assert_eq!(manual.source, Source::Manual);
    assert_eq!(manual.edited_text, "返利.");
}

fn history_db() -> storage::Database {
    let conn = Connection::open_in_memory().unwrap();
    storage::migrate_schema_with(&conn, |_| Ok(())).unwrap();
    conn.execute(
        "INSERT INTO history_record(id, timestamp, text, mode, duration_ms)
         VALUES ('source', ?1, '返利', 'assistant_raw', 0)",
        [timestamp(Utc::now())],
    )
    .unwrap();
    storage::Database {
        conn,
        recordings: Default::default(),
    }
}

#[test]
fn blank_observations_never_create_an_edit_version() {
    let db = history_db();
    let conn = db.connection();
    for blank in ["", " \n", "\u{FEFF}\u{200B}"] {
        let mut edit = record();
        edit.edited_text = blank.into();
        assert!(!save_observation(conn, &edit, ObservedEditScope::FollowSyncSettings).unwrap());
    }
    assert_eq!(final_text(conn, "source"), (None, None));
    assert_eq!(db.history_record("source").unwrap().active_edit_id, None);
    assert!(listed(conn).is_empty());
}

#[test]
fn legacy_blank_observations_show_the_output_without_changing_the_sync_parent() {
    let db = history_db();
    let conn = db.connection();
    assert!(insert(conn, &record()).unwrap());
    for blank in ["", " \u{200B}\n"] {
        conn.execute(
            "UPDATE history_record SET edited_text=?1, active_edit_id='legacy' WHERE id='source'",
            [blank],
        )
        .unwrap();
        assert!(listed(conn).is_empty());
        let row = db.history_record("source").unwrap();
        assert_eq!(row.edited_text, None);
        assert_eq!(row.active_edit_id.as_deref(), Some("legacy"));
        assert_eq!(
            storage::latest_dictation_text_in(conn, "local")
                .unwrap()
                .as_deref(),
            Some("返利")
        );
        assert_eq!(final_text(conn, "source").0.as_deref(), Some(blank));
    }
}

#[test]
fn observed_edit_is_stored_once_as_the_dictations_final_text() {
    let conn = db();
    assert!(insert(&conn, &record()).unwrap());
    assert_eq!(
        final_text(&conn, "source"),
        (Some("反力".into()), Some("observed".into()))
    );
    let payload: String = conn
        .query_row("SELECT payload FROM post_edit_record", [], |r| r.get(0))
        .unwrap();
    assert!(!payload.contains("反力") && !payload.contains("返利"));
    let listed = entry(&conn, "source").unwrap();
    assert_eq!(
        (listed.original_text.as_str(), listed.edited_text.as_str()),
        ("返利", "反力")
    );
    assert!(!listed.complete);
}

#[test]
fn listed_edits_include_the_dictations_app_identity_without_changing_the_payload() {
    let conn = db();
    let mut record = record();
    record.app_name = Some("Code.exe".into());
    assert!(insert(&conn, &record).unwrap());
    conn.execute(
        "UPDATE history_record SET active_edit_id='seen-at-open' WHERE id='source'",
        [],
    )
    .unwrap();
    let legacy = list_in(&conn, 10, 0).unwrap();
    assert_eq!(legacy[0].active_edit_id.as_deref(), Some("seen-at-open"));
    assert!(legacy[0].target_app_platform.is_none());
    assert!(legacy[0].target_app_key.is_none());
    conn.execute(
        "UPDATE history_record SET target_app_platform = 'windows', target_app_key = 'code.exe'
         WHERE id = 'source'",
        [],
    )
    .unwrap();
    let records = list_in(&conn, 10, 0).unwrap();
    let json = serde_json::to_value(&records[0]).unwrap();
    assert_eq!(json["appName"], "Code.exe");
    assert_eq!(json["targetAppPlatform"], "windows");
    assert_eq!(json["targetAppKey"], "code.exe");
    let payload: String = conn
        .query_row("SELECT payload FROM post_edit_record", [], |row| row.get(0))
        .unwrap();
    assert!(!payload.contains("targetAppKey"));
}

#[test]
fn observed_edit_needs_the_dictation_and_its_actual_output() {
    let conn = db();
    let mut missing = record();
    missing.record_id = "not-persisted".into();
    assert!(!insert(&conn, &missing).unwrap());
    // A superseded injection of this dictation typed different text.
    let mut superseded = record();
    superseded.original_text = "旧的返利".into();
    assert!(!insert(&conn, &superseded).unwrap());
    assert_eq!(final_text(&conn, "source"), (None, None));
}

#[test]
fn deletions_block_in_flight_writes_and_do_not_affect_other_sources() {
    for kind in ["record", "source"] {
        let conn = db();
        let record = record();
        assert!(insert(&conn, &record).unwrap());
        let id = if kind == "record" {
            &record.id
        } else {
            &record.record_id
        };
        delete(&conn, kind, id).unwrap();
        assert!(!insert(&conn, &record).unwrap());
        let mut other = record.clone();
        other.id = "other-injection".into();
        other.record_id = "other-source".into();
        assert!(insert(&conn, &other).unwrap());
        assert_eq!(listed(&conn).len(), 1);
        // Removing the entry keeps the dictation's final text.
        assert_eq!(final_text(&conn, "source").0.as_deref(), Some("反力"));
    }
}

#[test]
fn entries_follow_the_dictation_not_a_fixed_age() {
    let conn = db();
    let mut record = record();
    record.edited_text = record.original_text.clone();
    assert!(!insert(&conn, &record).unwrap());
    record.edited_text = "反力".into();
    // A write this old can only be a stale observer behind a tombstone.
    record.timestamp = timestamp(Utc::now() - Duration::days(TOMBSTONE_DAYS + 1));
    assert!(!insert(&conn, &record).unwrap());
    record.timestamp = timestamp(Utc::now());
    assert!(insert(&conn, &record).unwrap());
    conn.execute(
        "UPDATE post_edit_record SET timestamp=?1",
        [timestamp(Utc::now() - Duration::days(400))],
    )
    .unwrap();
    cleanup(&conn).unwrap();
    assert_eq!(listed(&conn).len(), 1);
    delete_source(&conn, "source").unwrap();
    assert!(listed(&conn).is_empty());
}

#[test]
fn only_latest_attempt_for_a_dictation_survives_duplicate_and_late_writes() {
    let conn = db();
    let mut first = record();
    first.timestamp = timestamp(Utc::now() - Duration::seconds(2));
    assert!(insert(&conn, &first).unwrap());
    assert!(!insert(&conn, &first).unwrap());
    let mut latest = first.clone();
    latest.id = "latest-injection".into();
    latest.timestamp = timestamp(Utc::now());
    latest.edited_text = "最终反力".into();
    assert!(insert(&conn, &latest).unwrap());
    assert!(!insert(&conn, &first).unwrap());
    let entries = listed(&conn);
    assert_eq!(entries.len(), 1);
    assert_eq!(
        (entries[0].id.as_str(), entries[0].edited_text.as_str()),
        ("latest-injection", "最终反力")
    );
}

#[test]
fn deleting_a_comparison_blocks_later_attempts_for_the_same_dictation() {
    let conn = db();
    let first = record();
    assert!(insert(&conn, &first).unwrap());
    delete_comparison(&conn, &first.id, None).unwrap();
    let mut retry = first.clone();
    retry.id = "newer-final".into();
    retry.timestamp = timestamp(Utc::now() + Duration::seconds(1));
    assert!(!insert(&conn, &retry).unwrap());
}

#[test]
fn delete_from_an_old_view_also_removes_the_replaced_injection() {
    let conn = db();
    let first = record();
    assert!(insert(&conn, &first).unwrap());
    let mut newer = first.clone();
    newer.id = "newer-final".into();
    newer.timestamp = timestamp(Utc::now() + Duration::seconds(1));
    assert!(insert(&conn, &newer).unwrap());
    delete_comparison(&conn, &first.id, Some(&first.record_id)).unwrap();
    assert!(!insert(&conn, &newer).unwrap());
    assert!(listed(&conn).is_empty());
}

#[test]
fn unstable_or_composing_text_is_not_saved_and_legacy_stability_is_unknown() {
    let conn = db();
    let mut record = record();
    record.stable = false;
    assert!(!insert(&conn, &record).unwrap());
    record.stable = true;
    record.composition = CompositionState::Active;
    assert!(!insert(&conn, &record).unwrap());
    let mut legacy = serde_json::to_value(&record).unwrap();
    for key in [
        "stable",
        "composition",
        "hasNewerUnconfirmedInput",
        "source",
    ] {
        legacy.as_object_mut().unwrap().remove(key);
    }
    let loaded: Record = serde_json::from_value(legacy).unwrap();
    assert!(!loaded.stable && !loaded.has_newer_unconfirmed_input);
    assert_eq!(
        (loaded.composition, loaded.source),
        (CompositionState::Unknown, Source::Observed)
    );
}

#[test]
fn newer_unconfirmed_input_is_saved_only_as_partial() {
    let conn = db();
    let mut record = record();
    record.has_newer_unconfirmed_input = true;
    record.complete = true;
    assert!(!insert(&conn, &record).unwrap());
    record.complete = false;
    assert!(insert(&conn, &record).unwrap());
    let loaded = entry(&conn, "source").unwrap();
    assert!(loaded.has_newer_unconfirmed_input && !loaded.complete);
}

#[test]
fn manual_edits_win_over_later_observations() {
    let conn = db();
    assert!(insert(&conn, &record()).unwrap());
    apply_final_text(&conn, "source", "反力学", true, Utc::now()).unwrap();
    let mut late = record();
    late.id = "late".into();
    late.timestamp = timestamp(Utc::now() + Duration::seconds(5));
    late.edited_text = "观察".into();
    assert!(!insert(&conn, &late).unwrap());
    // Hand-edited before any observation finished: none is stored either.
    apply_final_text(&conn, "other-source", "反力", false, Utc::now()).unwrap();
    let mut early = record();
    early.record_id = "other-source".into();
    assert!(!insert(&conn, &early).unwrap());
    assert_eq!(
        final_text(&conn, "source"),
        (Some("反力学".into()), Some("manual".into()))
    );
    let stored = entry(&conn, "source").unwrap();
    assert_eq!(
        (stored.edited_text.as_str(), stored.source),
        ("反力学", Source::Manual)
    );
    assert_eq!(
        (
            stored.app_name.as_deref(),
            stored.substitutions,
            stored.insertions
        ),
        (Some("Fixture"), Some(2), Some(1))
    );
}

#[test]
fn manual_edit_creates_an_entry_only_for_enabled_dictation() {
    let conn = db();
    dictation(&conn, "translated", "translate_en", Utc::now());
    apply_final_text(&conn, "source", "反力", true, Utc::now()).unwrap();
    apply_final_text(&conn, "translated", "rebate", true, Utc::now()).unwrap();
    apply_final_text(&conn, "other-source", "反力", false, Utc::now()).unwrap();
    let created = entry(&conn, "source").unwrap();
    assert_eq!((created.substitutions, created.complete), (Some(2), true));
    assert_eq!(listed(&conn).len(), 1);
    for id in ["source", "translated", "other-source"] {
        assert_eq!(final_text(&conn, id).1.as_deref(), Some("manual"));
    }
    assert!(apply_final_text(&conn, "missing", "x", true, Utc::now()).is_err());
}

#[test]
fn reverting_to_the_output_removes_the_edit_and_blocks_observers() {
    let conn = db();
    assert!(insert(&conn, &record()).unwrap());
    let result = apply_final_text(&conn, "source", "返利", true, Utc::now()).unwrap();
    assert!(result.edited_text.is_none());
    assert_eq!(final_text(&conn, "source"), (None, None));
    assert!(listed(&conn).is_empty());
    let mut late = record();
    late.id = "late".into();
    assert!(!insert(&conn, &late).unwrap());
    // An explicit edit after deletion is the user's choice and is kept.
    apply_final_text(&conn, "source", "反力", true, Utc::now()).unwrap();
    assert_eq!(entry(&conn, "source").unwrap().edited_text, "反力");
}

#[test]
fn legacy_entries_move_their_text_to_the_dictation() {
    let conn = db();
    dictation(&conn, "superseded", "assistant_raw", Utc::now());
    let legacy = |id: &str, source: &str, original: &str| {
        let mut value = serde_json::to_value(record()).unwrap();
        let fields = value.as_object_mut().unwrap();
        fields.remove("source");
        fields.insert("recordId".into(), source.into());
        fields.insert("originalText".into(), original.into());
        conn.execute(
            "INSERT INTO post_edit_record(id,source_id,timestamp,payload) VALUES (?1,?2,?3,?4)",
            params![id, source, timestamp(Utc::now()), value.to_string()],
        )
        .unwrap();
    };
    legacy("kept", "source", "返利");
    legacy("orphan", "deleted-dictation", "返利");
    legacy("mismatch", "superseded", "旧的返利");
    create_schema(&conn).unwrap();
    create_schema(&conn).unwrap();
    assert_eq!(
        final_text(&conn, "source"),
        (Some("反力".into()), Some("observed".into()))
    );
    assert_eq!(final_text(&conn, "superseded"), (None, None));
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM post_edit_record", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 1);
    let payload: String = conn
        .query_row("SELECT payload FROM post_edit_record", [], |r| r.get(0))
        .unwrap();
    assert!(!payload.contains("Text\""));
    assert_eq!(entry(&conn, "source").unwrap().edited_text, "反力");
}

#[test]
fn deleting_an_entry_restores_the_output_and_blocks_observers() {
    let conn = db();
    assert!(insert(&conn, &record()).unwrap());
    apply_final_text(&conn, "other-source", "反力", true, Utc::now()).unwrap();
    // The view may hold an injection ID already replaced by a newer one.
    assert_eq!(
        discard_edit(&conn, "stale-injection", Some("source"))
            .unwrap()
            .as_deref(),
        Some("source")
    );
    assert_eq!(final_text(&conn, "source"), (None, None));
    let mut late = record();
    late.id = "late".into();
    assert!(!insert(&conn, &late).unwrap());
    let manual = entry(&conn, "other-source").unwrap();
    discard_edit(&conn, &manual.id, None).unwrap();
    assert_eq!(final_text(&conn, "other-source"), (None, None));
    assert!(listed(&conn).is_empty());
}
