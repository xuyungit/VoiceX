//! Startup reconciliation and local queue status. The host supplies the
//! installation directory and machine fingerprint, including in tests.
use super::{
    credentials::{CredentialError, CredentialStore, DeviceIdentityStore, ResolvedDeviceIdentity},
    store::{active_space_in, get_overview_devices_in, OverviewDeviceSyncInfo},
};
use crate::storage::StorageError;
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error(transparent)]
    Credentials(#[from] CredentialError),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncV2StatusSnapshot {
    pub configured: bool,
    pub space_id: Option<String>,
    pub server_url: Option<String>,
    pub account_id: Option<String>,
    pub device_id: String,
    pub device_name: String,
    pub status: String,
    pub last_error: Option<String>,
    pub last_sync_at: Option<String>,
    pub scope_history: bool,
    pub scope_edits: bool,
    pub scope_sync_pending: bool,
    pub pending_ops_count: i64,
    pub pending_stats_count: i64,
    pub has_credentials: bool,
    pub devices: Vec<OverviewDeviceSyncInfo>,
}

pub fn get_status_snapshot_in(
    conn: &Connection,
    creds: &CredentialStore,
    device_id: &str,
) -> Result<SyncV2StatusSnapshot, StorageError> {
    let space = active_space_in(conn)?;
    let Some(space) = space else {
        return Ok(SyncV2StatusSnapshot {
            configured: false,
            space_id: None,
            server_url: None,
            account_id: None,
            device_id: device_id.to_string(),
            device_name: String::new(),
            status: "disabled".to_string(),
            last_error: None,
            last_sync_at: None,
            scope_history: false,
            scope_edits: false,
            scope_sync_pending: false,
            pending_ops_count: 0,
            pending_stats_count: 0,
            has_credentials: false,
            devices: vec![],
        });
    };

    let pending_ops_count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sync_outbox_ops o WHERE o.space_id = ?1 AND
               (o.op_type != 'knowledge.change' OR EXISTS (SELECT 1 FROM knowledge_scope k
                WHERE k.space=o.space_id AND k.domain=o.domain AND k.enabled=1))",
        params![space.space_id],
        |r| r.get(0),
    )?;
    let pending_stats_count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sync_stats_shards
             WHERE space_id = ?1 AND device_id = ?2 AND local_revision > acked_revision",
        params![space.space_id, space.device_id],
        |r| r.get(0),
    )?;

    let devices = if space.scope_config().enabled {
        get_overview_devices_in(conn, device_id)?
    } else {
        vec![]
    };
    let device_name = devices
        .iter()
        .find(|d| d.is_local)
        .map(|d| d.device_name.clone())
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_default();

    let has_credentials = creds
        .get(&space.space_id)
        .map_err(|e| StorageError::FileOpFailed(e.to_string()))?
        .is_some();
    let scope_sync_pending = space.scope_version > space.acked_scope_version;

    Ok(SyncV2StatusSnapshot {
        configured: true,
        space_id: Some(space.space_id),
        server_url: Some(space.server_url),
        account_id: Some(space.account_id),
        device_id: space.device_id,
        device_name,
        status: space.status,
        last_error: space.last_error,
        last_sync_at: space.last_sync_at,
        scope_history: space.scope_history,
        scope_edits: space.scope_edits,
        scope_sync_pending,
        pending_ops_count,
        pending_stats_count,
        has_credentials,
        devices,
    })
}

/// Reconcile this installation's external device identity (`device-identity.json`)
/// on startup (S4).
///
/// - On an existing machine's first boot after upgrading to S4, binds the current
///   `sync_device_id` to this machine's fingerprint on disk.
/// - On a cloned data directory (different machine fingerprint) or a pasted DB from
///   another device, rotates `user_config.sync_device_id` to a fresh local UUID,
///   disables any cloned `sync_spaces` rows belonging to the old device ID, and
///   removes their copied credentials so the clone can never silently hijack the
///   original device's token or overwrite its stats shards.
pub fn reconcile_startup_device_identity_in(
    conn: &Connection,
    data_dir: &std::path::Path,
    machine_fingerprint: &str,
) -> Result<ResolvedDeviceIdentity, IdentityError> {
    let db_device_id: Option<String> = conn
        .query_row(
            "SELECT value FROM user_config WHERE key = 'sync_device_id' LIMIT 1",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(StorageError::from)?
        .filter(|s| !s.trim().is_empty());
    let db_device_id = match db_device_id {
        Some(id) => Some(id),
        None => active_space_in(conn)?.map(|s| s.device_id),
    };

    let id_store = DeviceIdentityStore::in_data_dir(data_dir);
    // A pre-S4 original installation has credentials beside its v2 DB. A
    // DB-only copy has neither external identity nor credentials for its spaces.
    let mut db_only_clone = false;
    if !id_store.exists() {
        let mut stmt = conn
            .prepare("SELECT space_id FROM sync_spaces WHERE device_id=?1")
            .map_err(StorageError::from)?;
        let spaces = stmt
            .query_map(params![db_device_id], |r| r.get::<_, String>(0))
            .map_err(StorageError::from)?;
        let creds = CredentialStore::in_data_dir(data_dir);
        for space in spaces {
            db_only_clone = true;
            if creds.get(&space.map_err(StorageError::from)?)?.is_some() {
                db_only_clone = false;
                break;
            }
        }
    }
    let mut resolved = id_store.resolve_for_machine(
        if db_only_clone {
            None
        } else {
            db_device_id.as_deref()
        },
        machine_fingerprint,
    )?;
    resolved.rotated_for_new_install |= db_only_clone;

    let needs_device_id_write = resolved.rotated_for_new_install
        || db_device_id.as_deref() != Some(resolved.device_id.as_str());
    if !needs_device_id_write {
        return Ok(resolved);
    }

    let tx = conn.unchecked_transaction().map_err(StorageError::from)?;
    tx.execute(
        "INSERT INTO user_config (key, value) VALUES ('sync_device_id', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![resolved.device_id],
    )
    .map_err(StorageError::from)?;

    if resolved.rotated_for_new_install {
        let mut stmt = tx
            .prepare("SELECT space_id,server_url,device_id FROM sync_spaces WHERE device_id != ?1")
            .map_err(StorageError::from)?;
        let mismatched_spaces: Vec<(String, String, String)> = stmt
            .query_map(params![resolved.device_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(StorageError::from)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)?;

        if !mismatched_spaces.is_empty() {
            let now = Utc::now().to_rfc3339();
            tx.execute(
                "UPDATE sync_spaces
                 SET is_active = 0,
                     status = 'disabled',
                     last_error = 'Cloned installation detected; please pair this device again.',
                     updated_at = ?2
                 WHERE device_id != ?1",
                params![resolved.device_id, now],
            )
            .map_err(StorageError::from)?;

            let creds = CredentialStore::in_data_dir(data_dir);
            for (space_id, url, device) in mismatched_spaces {
                tx.execute(
                    "DELETE FROM sync_outbox_ops WHERE space_id=? AND op_type='knowledge.change'",
                    [&space_id],
                )
                .map_err(StorageError::from)?;
                for table in ["knowledge_scope", "knowledge_versions", "knowledge_parents"] {
                    tx.execute(&format!("DELETE FROM {table} WHERE space=?"), [&space_id])
                        .map_err(StorageError::from)?;
                }
                creds.remove(&space_id, &url, &device)?;
            }
        }
    }

    tx.commit().map_err(StorageError::from)?;
    Ok(resolved)
}
