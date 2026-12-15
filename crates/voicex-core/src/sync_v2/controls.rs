//! SQLite transitions shared by the two settings hosts. Network I/O runs outside these transactions.
use super::{
    knowledge,
    store::{active_space_in, update_sync_scope_tx},
};
use crate::storage::{self, StorageError};
use rusqlite::{params, Connection};
use voicex_sync_protocol::SyncDomain;

pub fn update_scope(
    conn: &Connection,
    space_id: &str,
    history: bool,
    edits: bool,
) -> Result<i64, StorageError> {
    let tx = conn.unchecked_transaction()?;
    update_sync_scope_tx(&tx, space_id, history, history && edits)?;
    let version = tx.query_row(
        "SELECT scope_version FROM sync_spaces WHERE space_id = ?1",
        [space_id],
        |r| r.get(0),
    )?;
    tx.commit()?;
    Ok(version)
}

pub fn record_removal(
    conn: &Connection,
    space_id: &str,
    device_id: &str,
) -> Result<(), StorageError> {
    conn.execute(
        "UPDATE sync_devices SET revoked_at=COALESCE(revoked_at, ?3), updated_at=?3
         WHERE space_id=?1 AND device_id=?2",
        params![space_id, device_id, chrono::Utc::now().to_rfc3339()],
    )?;
    Ok(())
}

pub fn disconnect(conn: &Connection, space_id: &str) -> Result<(), StorageError> {
    conn.execute(
        "UPDATE sync_spaces SET is_active=0, status='disabled', updated_at=?2 WHERE space_id=?1",
        params![space_id, chrono::Utc::now().to_rfc3339()],
    )?;
    Ok(())
}

pub fn mutate_knowledge(
    conn: &Connection,
    space_id: &str,
    domain: SyncDomain,
    mutate: impl FnOnce(&Connection) -> Result<(), StorageError>,
) -> Result<(), StorageError> {
    let tx = conn.unchecked_transaction()?;
    active_space_in(&tx)?
        .filter(|s| s.space_id == space_id && s.scope_config().enabled)
        .ok_or_else(|| StorageError::InvalidInput("Active sync space changed".into()))?;
    mutate(&tx)?;
    if knowledge::mask(&tx, space_id)? & domain.knowledge_bit() != 0 {
        let mut settings = storage::read_settings_for_update(&tx)?;
        knowledge::project(&tx, space_id, domain, &mut settings)?;
        storage::write_settings_in(&tx, &settings)?;
    }
    tx.commit()?;
    Ok(())
}
