//! Resolve only the edit heads that the user saw. An intervening edit remains
//! a separate recoverable branch in both desktop hosts.
use crate::{storage::StorageError, sync_v2::store::on_local_edit_applied_with_parents_tx};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use voicex_sync_protocol::EditKind;

pub fn resolve_edit_conflict_with_parents_in(
    conn: &Connection,
    record_id: &str,
    chosen_text: Option<&str>,
    expected_parent_edit_ids: Option<Vec<String>>,
) -> Result<(), StorageError> {
    let output: String = conn
        .query_row(
            "SELECT text FROM history_record WHERE id = ?1",
            params![record_id],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| StorageError::NotFound(record_id.to_string()))?;

    let tx = conn.unchecked_transaction()?;
    let edit_id = uuid::Uuid::new_v4().to_string();
    let now = Utc::now().to_rfc3339();
    match chosen_text.filter(|t| *t != output) {
        Some(text) => {
            on_local_edit_applied_with_parents_tx(
                &tx,
                record_id,
                &edit_id,
                EditKind::Manual,
                Some(text),
                &now,
                None,
                expected_parent_edit_ids,
            )?;
        }
        None => {
            on_local_edit_applied_with_parents_tx(
                &tx,
                record_id,
                &edit_id,
                EditKind::ManualRestore,
                None,
                &now,
                None,
                expected_parent_edit_ids,
            )?;
        }
    }
    tx.commit().map_err(StorageError::from)
}
