//! Offline repair of a Sync v2 device database from its encrypted server snapshot.
use chrono::Utc;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::Serialize;
use std::path::{Path, PathBuf};
use voicex_lib::services::history_service::HISTORY_MODE_TRANSLATE_READ;
use voicex_lib::storage::StorageError;
use voicex_lib::sync_v2::crypto::{decrypt_envelope, EnvelopeContext, MasterKey};
use voicex_lib::sync_v2::payloads::HistoryOpPayload;
use voicex_lib::sync_v2::store::{
    active_space_in, apply_remote_history_op_tx, init_schema, seed_all_legacy_local_edits_tx,
    RemoteApplyOutcome,
};
use voicex_sync_protocol::selfhost_space_id;
use voicex_sync_protocol::SyncDomain;

fn open_ro(path: &Path) -> Result<Connection, StorageError> {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| StorageError::ConnectionFailed(format!("{}: {e}", path.display())))
}

#[derive(Debug, Clone)]
pub struct RepairConfig {
    pub server_v2_db: PathBuf,
    pub in_device_db: PathBuf,
    pub out_device_db: PathBuf,
    pub recovery_key_file: PathBuf,
    pub replay_history_within_retention: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceRepairSnapshot {
    pub local_recording_count: i64,
    pub local_characters: i64,
    pub local_duration_ms: i64,
    pub local_llm_invoked: i64,
    pub history_record_count: i64,
    pub oldest_history_timestamp: Option<String>,
    pub newest_history_timestamp: Option<String>,
    pub edited_text_count: i64,
    pub edit_versions_count: i64,
    pub edit_conflict_count: i64,
    pub tombstone_count: i64,
    pub totals_local_revision: i64,
    pub totals_acked_revision: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepairReport {
    pub space_id: String,
    pub device_id: String,
    pub text_retention_days: u32,
    pub edits_envelopes_replayed: usize,
    pub history_envelopes_replayed: usize,
    pub history_records_backfilled: usize,
    pub legacy_private_edits_seeded: usize,
    pub deleted_ids_resurrected: i64,
    pub translate_read_leaked: i64,
    pub before: DeviceRepairSnapshot,
    pub after: DeviceRepairSnapshot,
}

fn snapshot_device_db(
    conn: &Connection,
    space_id: &str,
    device_id: &str,
) -> Result<DeviceRepairSnapshot, StorageError> {
    let (local_recording_count, local_characters, local_duration_ms, local_llm_invoked): (i64, i64, i64, i64) = conn
        .query_row(
            "SELECT total_recording_count, total_characters, total_duration_ms, llm_correction_count
             FROM device_usage_stats WHERE device_id = ?1",
            params![device_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?
        .unwrap_or((0, 0, 0, 0));
    let history_record_count: i64 =
        conn.query_row("SELECT COUNT(*) FROM history_record", [], |r| r.get(0))?;
    let (oldest_history_timestamp, newest_history_timestamp): (Option<String>, Option<String>) =
        conn.query_row(
            "SELECT MIN(timestamp), MAX(timestamp) FROM history_record",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
    let edited_text_count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM history_record WHERE edited_text IS NOT NULL AND edited_text != ''",
        [],
        |r| r.get(0),
    )?;
    let edit_versions_count: i64 =
        conn.query_row("SELECT COUNT(*) FROM history_edit_versions", [], |r| {
            r.get(0)
        })?;
    let edit_conflict_count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM history_record WHERE COALESCE(has_edit_conflict, 0) != 0",
        [],
        |r| r.get(0),
    )?;
    let tombstone_count: i64 =
        conn.query_row("SELECT COUNT(*) FROM history_tombstones", [], |r| r.get(0))?;
    let (totals_local_revision, totals_acked_revision): (i64, i64) = conn
        .query_row(
            "SELECT local_revision, acked_revision FROM sync_stats_shards
             WHERE space_id = ?1 AND device_id = ?2 AND shard_key = 'totals'",
            params![space_id, device_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .unwrap_or((0, 0));

    Ok(DeviceRepairSnapshot {
        local_recording_count,
        local_characters,
        local_duration_ms,
        local_llm_invoked,
        history_record_count,
        oldest_history_timestamp,
        newest_history_timestamp,
        edited_text_count,
        edit_versions_count,
        edit_conflict_count,
        tombstone_count,
        totals_local_revision,
        totals_acked_revision,
    })
}

/// Repair a paired device while preserving local dictations, edits and pending operations.
pub fn run_repair(cfg: &RepairConfig) -> Result<RepairReport, StorageError> {
    let recovery_key = std::fs::read_to_string(&cfg.recovery_key_file).map_err(|e| {
        StorageError::FileOpFailed(format!("{}: {e}", cfg.recovery_key_file.display()))
    })?;
    let master_key = MasterKey::from_recovery_key(recovery_key.trim())
        .map_err(|e| StorageError::InvalidInput(e.to_string()))?;

    let srv = open_ro(&cfg.server_v2_db)?;
    let server_id: String =
        srv.query_row("SELECT server_id FROM server_info WHERE id = 1", [], |r| {
            r.get(0)
        })?;

    let output = &cfg.out_device_db;
    let file_error = |e: std::io::Error| StorageError::FileOpFailed(e.to_string());
    let in_place = output == &cfg.in_device_db;
    if output.exists() {
        for input in [
            Some(&cfg.server_v2_db),
            Some(&cfg.recovery_key_file),
            (!in_place).then_some(&cfg.in_device_db),
        ]
        .into_iter()
        .flatten()
        {
            if same_file::is_same_file(input, output).map_err(file_error)? {
                return Err(StorageError::InvalidInput(
                    "repair output aliases an input file".into(),
                ));
            }
        }
    }
    // Explicit in-place repair uses the device transaction. For a separate output,
    // finish and validate the repair on a private snapshot before publishing.
    if in_place {
        return repair_device_snapshot(
            cfg,
            &srv,
            &server_id,
            &master_key,
            open_existing_rw(output)?,
        );
    }
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent).map_err(file_error)?;
    let tmp = tempfile::NamedTempFile::new_in(parent).map_err(file_error)?;
    let mut snapshot = open_existing_rw(tmp.path())?;
    backup_database(&open_ro(&cfg.in_device_db)?, &mut snapshot)?;
    snapshot.pragma_update(None, "journal_mode", "DELETE")?;
    let report = repair_device_snapshot(cfg, &srv, &server_id, &master_key, snapshot)?;
    if output.exists() {
        // SQLite's backup transaction also handles an existing destination in WAL mode.
        backup_database(&open_ro(tmp.path())?, &mut open_existing_rw(output)?)?;
    } else {
        tmp.persist_noclobber(output)
            .map_err(|e| file_error(e.error))?;
    }
    Ok(report)
}

fn open_existing_rw(path: &Path) -> Result<Connection, StorageError> {
    Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(StorageError::from)
}

fn backup_database(source: &Connection, destination: &mut Connection) -> Result<(), StorageError> {
    rusqlite::backup::Backup::new(source, destination)?
        .run_to_completion(200, std::time::Duration::from_millis(5), None)
        .map_err(StorageError::from)
}

fn repair_device_snapshot(
    cfg: &RepairConfig,
    srv: &Connection,
    server_id: &str,
    master_key: &MasterKey,
    dev: Connection,
) -> Result<RepairReport, StorageError> {
    let tx = dev.unchecked_transaction()?;
    init_schema(&tx)?;

    let space = active_space_in(&dev)?.ok_or_else(|| {
        StorageError::InvalidInput("device DB has no active v2 sync space".into())
    })?;
    let expected_space_id = selfhost_space_id(server_id, &space.account_id);
    if space.space_id != expected_space_id {
        return Err(StorageError::InvalidInput(format!(
            "space_id mismatch: device has {}, server has {}",
            space.space_id, expected_space_id
        )));
    }
    let expected_tag = master_key
        .derive_key_check_tag(&space.account_id, &space.space_id)
        .map_err(|e| StorageError::QueryFailed(e.to_string()))?;
    let stored_tag: Option<String> = srv.query_row(
        "SELECT key_check_tag FROM accounts WHERE account_id = ?1",
        params![space.account_id],
        |r| r.get(0),
    )?;
    if stored_tag.as_deref() != Some(expected_tag.as_str()) {
        return Err(StorageError::InvalidInput(
            "recovery key does not match server key_check_tag".into(),
        ));
    }

    let before = snapshot_device_db(&dev, &space.space_id, &space.device_id)?;

    let text_retention_days: u32 = dev.query_row(
        "SELECT json_extract(value, '$.textRetentionDays') FROM user_config WHERE key = 'app_settings'",
        [], |r| r.get::<_, Option<u32>>(0),
    ).optional()?.flatten().unwrap_or(0);
    let now = Utc::now().to_rfc3339();
    let mut edits_envelopes_replayed = 0;
    let mut history_envelopes_replayed = 0;
    let mut history_records_backfilled = 0;
    let mut max_edits_seq = space.edits_cursor;
    let mut max_history_seq = space.history_cursor;

    // Replay edits first so recovered records use the authoritative edit versions.
    for (domain, enabled) in [
        (SyncDomain::Edits, space.scope_edits),
        (SyncDomain::History, cfg.replay_history_within_retention),
    ] {
        if !space.scope_history || !enabled {
            continue;
        }
        let mut stmt = srv.prepare(
            "SELECT seq, op_id, object_id, revision, nonce, ciphertext
             FROM envelopes WHERE account_id = ?1 AND domain = ?2 AND superseded = 0
             ORDER BY seq",
        )?;
        let mut rows = stmt.query(params![space.account_id, domain.as_str()])?;
        while let Some(row) = rows.next()? {
            let seq: i64 = row.get(0)?;
            let op_id: String = row.get(1)?;
            let plaintext = decrypt_envelope(
                master_key,
                EnvelopeContext {
                    account_id: &space.account_id,
                    space_id: &space.space_id,
                    domain,
                    object_id: &row.get::<_, String>(2)?,
                    revision: row.get(3)?,
                    op_id: &op_id,
                },
                &row.get::<_, String>(4)?,
                &row.get::<_, String>(5)?,
            )
            .map_err(|e| StorageError::QueryFailed(format!("decrypt failed for {op_id}: {e}")))?;
            let op: HistoryOpPayload = serde_json::from_slice(&plaintext)
                .map_err(|e| StorageError::SerializeFailed(e.to_string()))?;
            let outcome = apply_remote_history_op_tx(
                &tx,
                &space.space_id,
                &space.device_id,
                &op,
                text_retention_days,
            )?;
            if domain == SyncDomain::Edits {
                edits_envelopes_replayed += 1;
                max_edits_seq = max_edits_seq.max(seq);
            } else {
                history_envelopes_replayed += 1;
                max_history_seq = max_history_seq.max(seq);
                if matches!(op, HistoryOpPayload::Create(_))
                    && outcome == RemoteApplyOutcome::Applied
                {
                    history_records_backfilled += 1;
                }
            }
        }
    }

    // Keep unimported local edits private.
    let legacy_private_edits_seeded = seed_all_legacy_local_edits_tx(&tx)?;

    // Refresh last-seen timestamps from the server.
    {
        let mut stmt =
            srv.prepare("SELECT device_id, last_seen_at FROM devices WHERE account_id = ?1")?;
        let rows = stmt.query_map(params![space.account_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (d_id, last_seen) = row?;
            tx.execute(
                "UPDATE sync_devices SET last_synced_at = ?3, updated_at = ?4
                 WHERE space_id = ?1 AND device_id = ?2",
                params![space.space_id, d_id, last_seen, now],
            )?;
        }
    }

    tx.execute(
        "UPDATE sync_spaces
         SET history_cursor = MAX(history_cursor, ?2),
             edits_cursor = MAX(edits_cursor, ?3),
             updated_at = ?4
         WHERE space_id = ?1",
        params![space.space_id, max_history_seq, max_edits_seq, now],
    )?;

    let deleted_ids_resurrected: i64 = dev.query_row(
        "SELECT COUNT(*) FROM history_record h
             JOIN history_tombstones t ON t.record_id = h.id AND t.space_id = ?1",
        params![space.space_id],
        |r| r.get(0),
    )?;
    let translate_read_leaked: i64 = dev.query_row(
        "SELECT COUNT(*) FROM history_record WHERE mode = ?1 AND sync_eligible = 1",
        params![HISTORY_MODE_TRANSLATE_READ],
        |r| r.get(0),
    )?;
    let after = snapshot_device_db(&dev, &space.space_id, &space.device_id)?;

    if deleted_ids_resurrected != 0 || translate_read_leaked != 0 {
        return Err(StorageError::InvalidInput(format!(
            "repair validation failed: {deleted_ids_resurrected} resurrected records, {translate_read_leaked} shared translate-and-read records"
        )));
    }
    tx.commit()?;

    Ok(RepairReport {
        space_id: space.space_id,
        device_id: space.device_id,
        text_retention_days,
        edits_envelopes_replayed,
        history_envelopes_replayed,
        history_records_backfilled,
        legacy_private_edits_seeded,
        deleted_ids_resurrected,
        translate_read_leaked,
        before,
        after,
    })
}
