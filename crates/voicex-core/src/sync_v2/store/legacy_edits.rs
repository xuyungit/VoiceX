use super::*;

/// Seed private (`is_shared = 0`) version rows for every local legacy `edited_text`
/// that does not yet have any `history_edit_versions` entry. Idempotent.
pub fn seed_all_legacy_local_edits_tx(conn: &Connection) -> Result<usize, StorageError> {
    let ids: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT h.id
                 FROM history_record h
                 WHERE h.edited_text IS NOT NULL
                   AND h.edited_text != ''
                   AND NOT EXISTS (
                       SELECT 1 FROM history_edit_versions v WHERE v.record_id = h.id
                   )",
        )?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        rows
    };

    let mut seeded = 0usize;
    for id in ids {
        if ensure_legacy_edit_seeded_tx(conn, &id)? {
            seeded += 1;
        }
    }
    Ok(seeded)
}

/// Explicitly promote existing unshared local edits on already-shared records
/// belonging to `space` into shared `history_edit_versions` and `sync_outbox_ops`.
pub fn import_existing_edits_tx(
    conn: &Connection,
    space: &SyncSpaceRecord,
) -> Result<usize, StorageError> {
    let record_ids: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT h.id
                 FROM history_record h
                 WHERE h.sync_eligible = 1
                   AND h.sync_space_id = ?1
                   AND h.edited_text IS NOT NULL
                   AND h.edited_text != ''
                   AND NOT EXISTS (
                       SELECT 1 FROM history_edit_versions v
                       WHERE v.record_id = h.id AND v.is_shared = 1
                   )",
        )?;
        let rows = stmt
            .query_map(params![space.space_id], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        rows
    };

    let mut imported = 0usize;
    for record_id in record_ids {
        ensure_legacy_edit_seeded_tx(conn, &record_id)?;
        let versions: Vec<(
            String,
            String,
            String,
            String,
            String,
            String,
            Option<String>,
            Option<String>,
        )> = {
            let mut stmt = conn.prepare(
                "SELECT edit_id, source_device_id, edit_kind, parent_edit_ids_json,
                            hlc, edited_at, final_text, metadata_json
                     FROM history_edit_versions
                     WHERE record_id = ?1 AND is_shared = 0
                     ORDER BY hlc ASC, edit_id ASC",
            )?;
            let rows = stmt
                .query_map(params![record_id], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            rows
        };

        for (
            edit_id,
            source_device_id,
            edit_kind_str,
            parents_json,
            hlc,
            edited_at,
            final_text,
            meta_json,
        ) in versions
        {
            let edit_kind: EditKind = edit_kind_str.parse().unwrap_or(EditKind::Observed);
            let parent_edit_ids: Vec<String> =
                serde_json::from_str(&parents_json).unwrap_or_default();
            let metadata: Option<EditMetadataPayload> = meta_json
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok());
            conn.execute(
                "UPDATE history_edit_versions
                 SET is_shared = 1, space_id = ?2
                 WHERE edit_id = ?1",
                params![edit_id, space.space_id],
            )?;
            let op = HistoryOpPayload::Edit(HistoryEditPayload {
                schema: PAYLOAD_SCHEMA_V1,
                edit_id: edit_id.clone(),
                record_id: record_id.clone(),
                source_device_id,
                edit_kind,
                parent_edit_ids,
                hlc,
                edited_at,
                final_text,
                metadata,
            });
            enqueue_outbox_op_tx(
                conn,
                &space.space_id,
                &format!("edit:{edit_id}"),
                SyncDomain::Edits,
                "history.edit",
                &record_id,
                &op,
            )?;
            imported += 1;
        }
        project_resolved_edits_to_history_tx(conn, &record_id)?;
    }

    Ok(imported)
}
