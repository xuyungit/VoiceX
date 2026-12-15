//! One Sync V2 pairing or push/pull cycle, independent of the desktop runtime.

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::time::Duration;
use thiserror::Error;
use voicex_sync_protocol::{
    selfhost_space_id, stats_object_id, DeviceUpdateRequest, EnvelopeStatus, EnvelopeSubmission,
    PairRedeemRequest, PushEnvelopesRequest, SyncDomain, DEFAULT_PULL_LIMIT, MAX_PUSH_BATCH_LEN,
    MAX_PUSH_BODY_BYTES,
};

use crate::storage::{self, StorageError};
use crate::sync_v2::credentials::{CredentialError, CredentialStore, SpaceCredentials};
use crate::sync_v2::crypto::{
    decode_sync_invite, decrypt_envelope, encode_sync_invite, encrypt_envelope, CryptoError,
    EnvelopeContext, MasterKey, SyncInvite,
};
use crate::sync_v2::payloads::{HistoryOpPayload, StatsShardPayload};
use crate::sync_v2::scope::can_send_outbox_op;
use crate::sync_v2::store::{
    ack_sync_scope_version_tx, active_space_in, apply_remote_history_op_tx,
    apply_remote_stats_daily_month_tx, apply_remote_stats_totals_tx,
    build_local_daily_month_shard_in, build_local_totals_shard_in, bump_local_stats_shard_tx,
    get_overview_devices_in, import_existing_edits_tx, seed_all_legacy_local_edits_tx,
    upsert_sync_space_tx, OverviewDeviceSyncInfo, SyncSpaceRecord,
};
use crate::sync_v2::transport::{SyncTransport, TransportError};

use super::outbox::{apply_outbox_reply, record_outbox_attempt};

pub(super) const PUSH_BATCH_SIZE: usize = MAX_PUSH_BATCH_LEN;
/// Safe request payload ceiling leaving headroom for `{"envelopes":[...]}` JSON framing.
const MAX_SAFE_PUSH_BODY_BYTES: usize = MAX_PUSH_BODY_BYTES - 8192;
pub(super) const OVERSIZED_ERROR_PREFIX: &str = "oversized:";

#[derive(Debug, Error)]
pub enum SyncEngineError {
    #[error("storage error: {0}")]
    Storage(#[from] StorageError),
    #[error("credential error: {0}")]
    Credential(#[from] CredentialError),
    #[error("crypto error: {0}")]
    Crypto(#[from] CryptoError),
    #[error("transport error: {0}")]
    Transport(#[from] TransportError),
    #[error("{0}")]
    InvalidState(String),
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairSuccessResult {
    pub space_id: String,
    pub account_id: String,
    pub server_id: String,
    pub device_id: String,
    pub recovery_key: String,
    pub generated_new_recovery_key: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceInviteResult {
    pub invite_code: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncCycleSummary {
    pub stats_pushed: usize,
    pub ops_pushed: usize,
    pub stats_pulled: usize,
    pub history_pulled: usize,
    pub edits_pulled: usize,
    pub knowledge_pulled: usize,
}

pub(crate) fn device_name_in(
    conn: &Connection,
    space: &SyncSpaceRecord,
) -> Result<String, StorageError> {
    let name: Option<String> = conn
        .query_row(
            "SELECT device_name FROM sync_devices WHERE space_id = ?1 AND device_id = ?2",
            params![space.space_id, space.device_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| space.device_id.clone()))
}

fn current_platform_name() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "macos"
    }
    #[cfg(target_os = "windows")]
    {
        "windows"
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        "linux"
    }
}

fn app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// The sync API borrows a synchronous connection through a unit-returning
/// callback. Take the operation once and return only an owned result, so the
/// database lock never needs to cross a network await.
pub(super) fn with_db_value<T>(
    with_conn: &impl Fn(&dyn Fn(&Connection) -> Result<(), StorageError>) -> Result<(), StorageError>,
    operation: impl FnOnce(&Connection) -> Result<T, StorageError>,
) -> Result<T, StorageError> {
    use std::cell::Cell;

    let operation = Cell::new(Some(operation));
    let result = Cell::new(None);
    with_conn(&|conn| {
        let run = operation.take().ok_or_else(|| {
            StorageError::QueryFailed("Sync database callback invoked twice".into())
        })?;
        result.set(Some(run(conn)?));
        Ok(())
    })?;
    result
        .into_inner()
        .ok_or_else(|| StorageError::QueryFailed("Sync database callback was not invoked".into()))
}

/// Pair this installation with a v2 server using a one-time pairing code and
/// either an existing recovery key (to join an existing space) or a freshly
/// generated one (for the first device in a new space).
#[allow(clippy::too_many_arguments)]
pub async fn pair_space<F, T>(
    with_conn: F,
    creds: &CredentialStore,
    transport: &T,
    server_url: &str,
    pairing_code: &str,
    device_id: &str,
    device_name: &str,
    recovery_key_input: Option<&str>,
    scope_history: bool,
    scope_edits: bool,
) -> Result<PairSuccessResult, SyncEngineError>
where
    F: Fn(&dyn Fn(&Connection) -> Result<(), StorageError>) -> Result<(), StorageError>,
    T: SyncTransport,
{
    let endpoint = server_url.trim().trim_end_matches('/');
    transport.check_server_url(endpoint)?;
    let proof = creds.pairing_proof(endpoint, device_id)?;
    let previous_space: Option<String> = with_db_value(&with_conn, |conn| {
        conn.query_row(
            "SELECT space_id FROM sync_spaces WHERE server_url=?1 AND device_id=?2
             ORDER BY is_active DESC, updated_at DESC LIMIT 1",
            params![endpoint, device_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(StorageError::from)
    })?;
    let previous_device_token = previous_space
        .map(|space| creds.get(&space))
        .transpose()?
        .flatten()
        .map(|c| c.device_token);
    let redeem = transport
        .pair_redeem(&PairRedeemRequest {
            pairing_code: pairing_code.trim().to_string(),
            device_id: device_id.trim().to_string(),
            device_name: device_name.trim().to_string(),
            platform: current_platform_name().to_string(),
            app_version: app_version().to_string(),
            installation_proof: Some(proof),
            previous_device_token,
        })
        .await?;

    let space_id = selfhost_space_id(&redeem.server_id, &redeem.account_id);
    let stored_creds = creds.get(&space_id)?;
    let trimmed_rk = recovery_key_input
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| stored_creds.as_ref().map(|c| c.recovery_key.as_str()));

    let (master_key, generated_new) = match trimmed_rk {
        Some(rk) => (MasterKey::from_recovery_key(rk)?, false),
        None => {
            if redeem.key_check_tag.is_some() {
                return Err(SyncEngineError::InvalidState(
                    "This sync account already has encrypted data; enter the existing recovery key to join."
                        .into(),
                ));
            }
            (MasterKey::generate(), true)
        }
    };

    let key_check_tag = master_key.derive_key_check_tag(&redeem.account_id, &space_id)?;
    if let Some(expected) = redeem.key_check_tag.as_deref() {
        if expected != key_check_tag {
            return Err(SyncEngineError::InvalidState(
                "Recovery key does not match this sync account's existing encryption key.".into(),
            ));
        }
    }

    let recovery_key = master_key.to_recovery_key();
    creds.save(
        &space_id,
        &SpaceCredentials {
            device_token: redeem.device_token.clone(),
            recovery_key: recovery_key.clone(),
        },
    )?;

    let effective_edits = scope_history && scope_edits;
    let grants = with_db_value(&with_conn, |conn| super::knowledge::mask(conn, &space_id))?;
    transport
        .update_device(
            &redeem.device_token,
            &redeem.device_id,
            &DeviceUpdateRequest {
                knowledge_scopes: Some(grants),
                device_name: device_name.trim().to_string(),
                platform: current_platform_name().to_string(),
                app_version: app_version().to_string(),
                allow_stats: true,
                allow_history: scope_history,
                allow_edits: effective_edits,
                key_check_tag: Some(key_check_tag.clone()),
            },
        )
        .await?;

    let server_url_clean = server_url.trim().trim_end_matches('/').to_string();
    let device_name_clean = device_name.trim().to_string();
    let dev_id_owned = redeem.device_id.clone();
    let server_id_owned = redeem.server_id.clone();
    let account_id_owned = redeem.account_id.clone();
    let space_id_owned = space_id.clone();
    let tag_owned = key_check_tag.clone();

    with_conn(&|conn| {
        let tx = conn.unchecked_transaction()?;
        upsert_sync_space_tx(
            &tx,
            &space_id_owned,
            "selfhost",
            &server_url_clean,
            &server_id_owned,
            &account_id_owned,
            &dev_id_owned,
            scope_history,
            effective_edits,
            Some(&tag_owned),
            true,
        )?;
        let now = Utc::now().to_rfc3339();
        tx.execute(
            "INSERT INTO sync_devices (space_id, device_id, device_name, platform, app_version, last_synced_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6)
             ON CONFLICT(space_id, device_id) DO UPDATE SET
                device_name = excluded.device_name,
                platform = excluded.platform,
                app_version = excluded.app_version,
                revoked_at = NULL,
                updated_at = excluded.updated_at",
            params![
                space_id_owned,
                dev_id_owned,
                device_name_clean,
                current_platform_name(),
                app_version(),
                now
            ],
        )?;

        // Ensure local totals shard & any existing local months are marked dirty to publish on first sync.
        let has_totals_shard: bool = tx
            .query_row(
                "SELECT 1 FROM sync_stats_shards WHERE space_id = ?1 AND device_id = ?2 AND shard_key = 'totals'",
                params![space_id_owned, dev_id_owned],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if !has_totals_shard {
            bump_local_stats_shard_tx(&tx, &space_id_owned, &dev_id_owned, "totals")?;
        }

        let months: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT DISTINCT substr(local_date, 1, 7) FROM daily_usage_stats
                     WHERE device_id = ?1 AND length(local_date) >= 7
                     UNION
                     SELECT DISTINCT substr(local_date, 1, 7) FROM daily_model_usage_stats
                     WHERE device_id = ?1 AND length(local_date) >= 7",
            )?;
            let rows = stmt
                .query_map(params![dev_id_owned], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            rows
        };
        for month in months {
            let shard_key = format!("daily:{month}");
            let exists: bool = tx
                .query_row(
                    "SELECT 1 FROM sync_stats_shards WHERE space_id = ?1 AND device_id = ?2 AND shard_key = ?3",
                    params![space_id_owned, dev_id_owned, shard_key],
                    |_| Ok(true),
                )
                .optional()?
                .unwrap_or(false);
            if !exists {
                bump_local_stats_shard_tx(&tx, &space_id_owned, &dev_id_owned, &shard_key)?;
            }
        }

        // Unshared edits stay private when pairing for the first time.
        seed_all_legacy_local_edits_tx(&tx)?;

        tx.commit().map_err(StorageError::from)
    })?;

    Ok(PairSuccessResult {
        space_id,
        account_id: redeem.account_id,
        server_id: redeem.server_id,
        device_id: redeem.device_id,
        recovery_key,
        generated_new_recovery_key: generated_new,
    })
}

/// Request a one-time pairing code from the server using this device's active
/// credentials and pack it locally with `server_url` + E2EE `recovery_key` into
/// a single pasteable `VXSYNC2-...` invite code for another device.
pub async fn create_device_invite<F, T>(
    with_conn: F,
    creds: &CredentialStore,
    transport: &T,
    ttl_minutes: Option<i64>,
) -> Result<DeviceInviteResult, SyncEngineError>
where
    F: Fn(&dyn Fn(&Connection) -> Result<(), StorageError>) -> Result<(), StorageError>,
    T: SyncTransport,
{
    let Some(space) = with_db_value(&with_conn, active_space_in)? else {
        return Err(SyncEngineError::InvalidState(
            "No active Sync v2 space configured".into(),
        ));
    };
    if space.status == "disabled" || space.status == "revoked" {
        return Err(SyncEngineError::InvalidState(
            "Sync space is not active; reconnect this device first.".into(),
        ));
    }
    transport.check_server_url(&space.server_url)?;
    let Some(space_creds) = creds.get(&space.space_id)? else {
        return Err(SyncEngineError::InvalidState(
            "Missing local sync credentials; please pair this device again.".into(),
        ));
    };

    let issued = transport
        .create_pairing_code(&space_creds.device_token, ttl_minutes)
        .await?;
    let invite_code = encode_sync_invite(&SyncInvite {
        server_url: space.server_url,
        pairing_code: issued.pairing_code,
        recovery_key: space_creds.recovery_key,
    })?;
    Ok(DeviceInviteResult {
        invite_code,
        expires_at: issued.expires_at,
    })
}

/// Join an existing sync space by decoding a one-time `VXSYNC2-...` invite code
/// generated on another already-synced device.
#[allow(clippy::too_many_arguments)]
pub async fn join_space_with_invite<F, T>(
    with_conn: F,
    creds: &CredentialStore,
    transport: &T,
    invite_code: &str,
    device_id: &str,
    device_name: &str,
    scope_history: bool,
    scope_edits: bool,
) -> Result<PairSuccessResult, SyncEngineError>
where
    F: Fn(&dyn Fn(&Connection) -> Result<(), StorageError>) -> Result<(), StorageError>,
    T: SyncTransport,
{
    let invite = decode_sync_invite(invite_code)?;
    pair_space(
        with_conn,
        creds,
        transport,
        &invite.server_url,
        &invite.pairing_code,
        device_id,
        device_name,
        Some(&invite.recovery_key),
        scope_history,
        scope_edits,
    )
    .await
}

/// Run one complete push + pull synchronization cycle for the active sync space.
pub(super) async fn sync_once<F, T>(
    with_conn: F,
    creds: &CredentialStore,
    transport: &T,
    text_retention_days: u32,
    flush_pending_audio_deletes_in: impl Fn(&Connection) -> Result<usize, StorageError>,
) -> Result<SyncCycleSummary, SyncEngineError>
where
    F: Fn(&dyn Fn(&Connection) -> Result<(), StorageError>) -> Result<(), StorageError>,
    T: SyncTransport,
{
    let Some(space) = with_db_value(&with_conn, active_space_in)? else {
        return Ok(SyncCycleSummary::default());
    };
    if space.status == "disabled" || space.status == "revoked" {
        return Ok(SyncCycleSummary::default());
    }

    if let Some(deadline) = space.retry_at_ms {
        let remaining = deadline.saturating_sub(Utc::now().timestamp_millis());
        if remaining > 0 {
            return Err(TransportError::RateLimited {
                retry_after: Duration::from_millis(remaining as u64),
            }
            .into());
        }
    }
    transport.check_server_url(&space.server_url)?;
    let Some(space_creds) = creds.get(&space.space_id)? else {
        let msg = "Missing local sync credentials; please pair this device again.".to_string();
        mark_space_status(&with_conn, &space.space_id, "error", Some(&msg), false)?;
        return Err(SyncEngineError::InvalidState(msg));
    };
    let master_key = MasterKey::from_recovery_key(&space_creds.recovery_key)?;
    let expected_tag = master_key.derive_key_check_tag(&space.account_id, &space.space_id)?;

    mark_space_status(&with_conn, &space.space_id, "syncing", None, false)?;

    let cycle_res = run_sync_cycle_inner(
        &with_conn,
        &space,
        &space_creds.device_token,
        &master_key,
        &expected_tag,
        transport,
        text_retention_days,
        flush_pending_audio_deletes_in,
    )
    .await;

    match cycle_res {
        Ok(summary) => {
            mark_space_status(&with_conn, &space.space_id, "live", None, true)?;
            Ok(summary)
        }
        Err(err @ SyncEngineError::Transport(TransportError::RateLimited { retry_after })) => {
            let deadline = Utc::now().timestamp_millis() + retry_after.as_millis() as i64;
            with_conn(&|conn| {
                conn.execute(
                    "UPDATE sync_spaces SET status='waiting', last_error=NULL, retry_at_ms=?2,
                              updated_at=?3 WHERE space_id=?1",
                    params![space.space_id, deadline, Utc::now().to_rfc3339()],
                )?;
                Ok(())
            })?;
            Err(err)
        }
        Err(err) => {
            let new_status = match &err {
                SyncEngineError::Transport(TransportError::DeviceRevoked(_)) => "revoked",
                _ => "error",
            };
            let msg = err.to_string();
            let _ = mark_space_status(&with_conn, &space.space_id, new_status, Some(&msg), false);
            Err(err)
        }
    }
}

fn mark_space_status<F>(
    with_conn: &F,
    space_id: &str,
    status: &str,
    last_error: Option<&str>,
    touch_last_sync: bool,
) -> Result<(), StorageError>
where
    F: Fn(&dyn Fn(&Connection) -> Result<(), StorageError>) -> Result<(), StorageError>,
{
    let now = Utc::now().to_rfc3339();
    with_conn(&|conn| {
        if touch_last_sync {
            conn.execute(
                "UPDATE sync_spaces SET status = ?2, retry_at_ms = NULL, last_error = ?3, last_sync_at = ?4, updated_at = ?4 WHERE space_id = ?1",
                params![space_id, status, last_error, now],
            )?;
        } else {
            conn.execute(
                "UPDATE sync_spaces SET status = ?2, retry_at_ms = NULL, last_error = ?3, updated_at = ?4 WHERE space_id = ?1",
                params![space_id, status, last_error, now],
            )?;
        }
        Ok(())
    })
}

fn estimate_submission_json_bytes(sub: &EnvelopeSubmission) -> usize {
    serde_json::to_vec(sub).map(|v| v.len() + 2).unwrap_or(
        sub.op_id.len() + sub.object_id.len() + sub.nonce.len() + sub.ciphertext.len() + 160,
    )
}

fn active_scope_version(conn: &Connection, space_id: &str) -> Result<Option<i64>, StorageError> {
    conn.query_row(
        "SELECT scope_version FROM sync_spaces WHERE space_id = ?1 AND is_active = 1",
        [space_id],
        |r| r.get(0),
    )
    .optional()
    .map_err(StorageError::from)
}

async fn run_sync_cycle_inner<F, T>(
    with_conn: &F,
    space: &SyncSpaceRecord,
    device_token: &str,
    master_key: &MasterKey,
    expected_tag: &str,
    transport: &T,
    text_retention_days: u32,
    flush_pending_audio_deletes_in: impl Fn(&Connection) -> Result<usize, StorageError>,
) -> Result<SyncCycleSummary, SyncEngineError>
where
    F: Fn(&dyn Fn(&Connection) -> Result<(), StorageError>) -> Result<(), StorageError>,
    T: SyncTransport,
{
    let mut summary = SyncCycleSummary::default();
    let mut non_fatal_errors: Vec<String> = Vec::new();
    let cycle_scope_version = space.scope_version;
    let knowledge_scopes = with_db_value(with_conn, |conn| {
        super::knowledge::mask(conn, &space.space_id)
    })?;
    let scope_is_current = || {
        with_db_value(with_conn, |conn| {
            active_scope_version(conn, &space.space_id)
        })
        .map(|version| version == Some(cycle_scope_version))
    };

    // 1. Refresh account & devices metadata + verify key_check_tag
    let account = transport.get_account(device_token).await?;
    if let Some(remote_tag) = account.key_check_tag.as_deref() {
        if remote_tag != expected_tag {
            return Err(SyncEngineError::InvalidState(
                "Recovery key mismatch with server sync space.".into(),
            ));
        }
    }
    let devices_clone = account.devices.clone();
    let space_id = space.space_id.clone();
    with_conn(&|conn| {
        let tx = conn.unchecked_transaction()?;
        let now = Utc::now().to_rfc3339();
        for d in &devices_clone {
            // N1: Always advance `last_synced_at` monotonically from server's authoritative `last_seen_at`.
            tx.execute(
                "INSERT INTO sync_devices (space_id, device_id, device_name, platform, app_version, last_synced_at, revoked_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(space_id, device_id) DO UPDATE SET
                    device_name = excluded.device_name,
                    platform = excluded.platform,
                    app_version = excluded.app_version,
                    last_synced_at = CASE
                        WHEN sync_devices.last_synced_at IS NULL OR excluded.last_synced_at > sync_devices.last_synced_at
                        THEN excluded.last_synced_at
                        ELSE sync_devices.last_synced_at
                    END,
                    revoked_at = excluded.revoked_at,
                    updated_at = excluded.updated_at",
                params![
                    space_id,
                    d.device_id,
                    d.device_name,
                    d.platform,
                    d.app_version,
                    d.last_seen_at,
                    d.revoked_at,
                    now
                ],
            )?;
            tx.execute(
                "INSERT INTO device_registry (device_id, device_name, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(device_id) DO UPDATE SET device_name = excluded.device_name, updated_at = excluded.updated_at",
                params![d.device_id, d.device_name, now],
            )?;
        }
        tx.commit().map_err(StorageError::from)
    })?;

    // 1.5 (S6): If local scope was updated while offline (`scope_version > acked_scope_version`),
    // push the latest device scope to the server BEFORE pushing any domain envelopes.
    if space.scope_version > space.acked_scope_version
        || account
            .devices
            .iter()
            .any(|d| d.device_id == space.device_id && d.knowledge_scopes != knowledge_scopes)
    {
        let device_name = with_db_value(with_conn, |conn| device_name_in(conn, space))?;
        let effective_edits = space.scope_history && space.scope_edits;
        let accepted = transport
            .update_device(
                device_token,
                &space.device_id,
                &DeviceUpdateRequest {
                    knowledge_scopes: Some(knowledge_scopes),
                    device_name,
                    platform: current_platform_name().to_string(),
                    app_version: app_version().to_string(),
                    allow_stats: true,
                    allow_history: space.scope_history,
                    allow_edits: effective_edits,
                    key_check_tag: space.key_check_tag.clone(),
                },
            )
            .await?;
        if accepted.knowledge_scopes != knowledge_scopes {
            return Err(SyncEngineError::InvalidState(
                "Upgrade the sync server to enable dictionary, rule and prompt sync.".into(),
            ));
        }
        let sid = space.space_id.clone();
        let ver = space.scope_version;
        with_conn(&|conn| {
            let tx = conn.unchecked_transaction()?;
            ack_sync_scope_version_tx(&tx, &sid, ver)?;
            tx.commit().map_err(StorageError::from)
        })?;
    }

    let baseline_key = format!(
        "own_stats_reconciled:{}:{}",
        space.space_id, space.device_id
    );
    let reconciled: bool = with_db_value(with_conn, |conn| {
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM user_config WHERE key=?1)",
            [&baseline_key],
            |r| r.get(0),
        )
        .map_err(StorageError::from)
    })?;
    if !reconciled {
        let mut cursor = 0;
        let mut own = Vec::new();
        loop {
            let page = transport
                .pull_envelopes(device_token, SyncDomain::Stats, cursor, DEFAULT_PULL_LIMIT)
                .await?;
            for item in page.items.iter().filter(|i| i.device_id == space.device_id) {
                let plain = decrypt_envelope(
                    master_key,
                    EnvelopeContext {
                        account_id: &space.account_id,
                        space_id: &space.space_id,
                        domain: SyncDomain::Stats,
                        object_id: &item.object_id,
                        revision: item.revision,
                        op_id: &item.op_id,
                    },
                    &item.nonce,
                    &item.ciphertext,
                )?;
                let payload: StatsShardPayload = serde_json::from_slice(&plain)
                    .map_err(|e| StorageError::SerializeFailed(e.to_string()))?;
                let (device, key, rev) = match &payload {
                    StatsShardPayload::Totals(t) => {
                        (&t.device_id, "totals".to_string(), t.revision)
                    }
                    StatsShardPayload::DailyMonth(d) => {
                        (&d.device_id, format!("daily:{}", d.month), d.revision)
                    }
                };
                if device != &space.device_id
                    || stats_object_id(device, &key) != item.object_id
                    || rev != item.revision
                    || rev < 1
                {
                    return Err(SyncEngineError::InvalidState(
                        "stats envelope and payload identity disagree".into(),
                    ));
                }
                own.push(payload);
            }
            if !page.has_more {
                break;
            }
            if page.next_cursor <= cursor {
                return Err(SyncEngineError::InvalidState(
                    "stats cursor did not advance".into(),
                ));
            }
            cursor = page.next_cursor;
        }
        with_conn(&|conn| {
            let tx = conn.unchecked_transaction()?;
            for shard in &own {
                super::stats_baseline::reconcile(&tx, &space.space_id, &space.device_id, shard)?;
            }
            tx.execute(
                "INSERT OR REPLACE INTO user_config(key,value) VALUES (?1,'1')",
                [&baseline_key],
            )?;
            tx.commit().map_err(StorageError::from)
        })?;
    }

    // 2. Push dirty local stats shards (`local_revision > acked_revision`) in size- and count-bounded batches (S9)
    let dirty_shards = with_db_value(with_conn, |conn| {
        let mut stmt = conn.prepare(
            "SELECT shard_key, local_revision
                 FROM sync_stats_shards
                 WHERE space_id = ?1 AND device_id = ?2 AND local_revision > acked_revision
                 ORDER BY shard_key ASC",
        )?;
        let rows = stmt
            .query_map(params![space.space_id, space.device_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut list = Vec::with_capacity(rows.len());
        for (shard_key, rev) in rows {
            if shard_key == "totals" {
                let payload = build_local_totals_shard_in(conn, &space.device_id, rev)?;
                list.push((shard_key, rev, StatsShardPayload::Totals(payload)));
            } else if let Some(month) = shard_key.strip_prefix("daily:") {
                let payload = build_local_daily_month_shard_in(conn, &space.device_id, month, rev)?;
                list.push((shard_key, rev, StatsShardPayload::DailyMonth(payload)));
            }
        }
        Ok(list)
    })?;

    if !dirty_shards.is_empty() {
        let mut prepared_stats: Vec<(EnvelopeSubmission, String, i64, usize)> =
            Vec::with_capacity(dirty_shards.len());
        for (shard_key, rev, payload) in &dirty_shards {
            let plaintext = serde_json::to_vec(payload).map_err(|e| {
                SyncEngineError::Storage(StorageError::SerializeFailed(e.to_string()))
            })?;
            let object_id = stats_object_id(&space.device_id, shard_key);
            let op_id = format!("stats:{}:{}:{}", space.device_id, shard_key, rev);
            let sealed = encrypt_envelope(
                master_key,
                EnvelopeContext {
                    account_id: &space.account_id,
                    space_id: &space.space_id,
                    domain: SyncDomain::Stats,
                    object_id: &object_id,
                    revision: *rev,
                    op_id: &op_id,
                },
                &plaintext,
            )?;
            let sub = EnvelopeSubmission {
                op_id: op_id.clone(),
                domain: SyncDomain::Stats,
                object_id,
                revision: *rev,
                nonce: sealed.nonce_b64,
                ciphertext: sealed.ciphertext_b64,
            };
            let est = estimate_submission_json_bytes(&sub);
            if est > MAX_SAFE_PUSH_BODY_BYTES {
                non_fatal_errors.push(format!(
                    "Stats shard '{}' (rev {}) exceeds 2 MiB server limit ({} bytes)",
                    shard_key, rev, est
                ));
                continue;
            }
            prepared_stats.push((sub, shard_key.clone(), *rev, est));
        }

        let mut idx = 0;
        while idx < prepared_stats.len() {
            let mut batch_subs = Vec::new();
            let mut batch_meta = Vec::new();
            let mut batch_bytes = 32usize;
            while idx < prepared_stats.len() && batch_subs.len() < MAX_PUSH_BATCH_LEN {
                let (_, _, _, est) = &prepared_stats[idx];
                if !batch_subs.is_empty() && batch_bytes + *est > MAX_SAFE_PUSH_BODY_BYTES {
                    break;
                }
                let (sub, sk, rev, sz) = &prepared_stats[idx];
                batch_subs.push(sub.clone());
                batch_meta.push((sub.op_id.clone(), sk.clone(), *rev));
                batch_bytes += *sz;
                idx += 1;
            }

            let resp = transport
                .push_envelopes(
                    device_token,
                    &PushEnvelopesRequest {
                        envelopes: batch_subs,
                    },
                )
                .await?;

            with_conn(&|conn| {
                let tx = conn.unchecked_transaction()?;
                let now = Utc::now().to_rfc3339();
                for res in &resp.results {
                    if matches!(
                        res.status,
                        EnvelopeStatus::Duplicate | EnvelopeStatus::StaleIgnored
                    ) {
                        tx.execute("DELETE FROM user_config WHERE key=?1", [&baseline_key])?;
                    }
                    if res.status == EnvelopeStatus::Accepted {
                        if let Some((_, shard_key, rev)) =
                            batch_meta.iter().find(|(oid, _, _)| oid == &res.op_id)
                        {
                            tx.execute(
                                "UPDATE sync_stats_shards
                                 SET acked_revision = MAX(acked_revision, ?4), last_synced_at = ?5, updated_at = ?5
                                 WHERE space_id = ?1 AND device_id = ?2 AND shard_key = ?3",
                                params![space.space_id, space.device_id, shard_key, rev, now],
                            )?;
                        }
                    }
                }
                tx.commit().map_err(StorageError::from)
            })?;
            summary.stats_pushed += resp.results.len();
        }
    }

    // 3. Push pending outbox history/edit ops in byte- and count-bounded batches,
    //    verifying `scope_version` before mutating queue or sending (S5, S9).
    let scope = space.scope_config();
    'outbox: loop {
        if !scope_is_current()? {
            break;
        }
        let batch = with_db_value(with_conn, |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT o.op_id, o.domain, o.op_type, o.record_id, o.payload_json,
                            COALESCE(h.sync_eligible, 1)
                     FROM sync_outbox_ops o
                     LEFT JOIN history_record h ON h.id = o.record_id
                     WHERE o.space_id = ?1
                       AND (o.op_type != 'knowledge.change' OR EXISTS (SELECT 1 FROM knowledge_scope k WHERE k.space=o.space_id AND k.domain=o.domain AND k.enabled=1))
                       AND (o.last_error IS NULL OR o.last_error NOT LIKE 'oversized:%')
                     ORDER BY o.created_at ASC, o.op_id ASC
                     LIMIT ?2",
                )?;
            let rows = stmt
                .query_map(params![space.space_id, PUSH_BATCH_SIZE as i64], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, i32>(5)? != 0,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })?;
        if batch.is_empty() {
            break;
        }

        let mut disallowed_ids = Vec::new();
        let mut oversized_ops: Vec<(String, String)> = Vec::new();
        let mut prepared_ops: Vec<(EnvelopeSubmission, usize)> = Vec::new();
        for (op_id, domain_str, op_type, record_id, payload_json, sync_eligible) in &batch {
            let record_was_shared = *sync_eligible || op_type == "history.delete";
            let domain: SyncDomain = domain_str.parse().map_err(SyncEngineError::InvalidState)?;
            let permitted = if domain.knowledge_bit() != 0 {
                op_type == "knowledge.change" && knowledge_scopes & domain.knowledge_bit() != 0
            } else {
                can_send_outbox_op(&scope, op_type, record_was_shared)
            };
            if !permitted {
                disallowed_ids.push(op_id.clone());
                continue;
            }

            let sealed = encrypt_envelope(
                master_key,
                EnvelopeContext {
                    account_id: &space.account_id,
                    space_id: &space.space_id,
                    domain,
                    object_id: record_id,
                    revision: 0,
                    op_id,
                },
                payload_json.as_bytes(),
            )?;
            let sub = EnvelopeSubmission {
                op_id: op_id.clone(),
                domain,
                object_id: record_id.clone(),
                revision: 0,
                nonce: sealed.nonce_b64,
                ciphertext: sealed.ciphertext_b64,
            };
            let est = estimate_submission_json_bytes(&sub);
            if est > MAX_SAFE_PUSH_BODY_BYTES {
                let msg = format!(
                    "{OVERSIZED_ERROR_PREFIX} op '{}' (record '{}') exceeds 2 MiB server limit ({} bytes)",
                    op_id, record_id, est
                );
                non_fatal_errors.push(msg.clone());
                oversized_ops.push((op_id.clone(), msg));
                continue;
            }
            prepared_ops.push((sub, est));
        }

        if !oversized_ops.is_empty() {
            with_db_value(with_conn, |conn| {
                record_outbox_attempt(
                    conn,
                    &space.space_id,
                    oversized_ops
                        .iter()
                        .map(|(id, message)| (id.as_str(), Err(message.as_str()))),
                )
            })?;
        }

        if !disallowed_ids.is_empty() {
            // S5: Re-verify scope_version inside the write transaction before dropping ops.
            let scope_changed = with_db_value(with_conn, |conn| {
                let tx = conn.unchecked_transaction()?;
                if active_scope_version(&tx, &space.space_id)? != Some(cycle_scope_version) {
                    return Ok(true);
                }
                for op_id in &disallowed_ids {
                    tx.execute(
                        "DELETE FROM sync_outbox_ops WHERE space_id = ?1 AND op_id = ?2",
                        params![space.space_id, op_id],
                    )?;
                }
                tx.commit()?;
                Ok(false)
            })?;
            if scope_changed {
                break;
            }
        }

        // The SELECT already caps this page at MAX_PUSH_BATCH_LEN. Split it
        // by byte size, keeping the original submission for reply validation.
        let mut prepared = prepared_ops.into_iter().peekable();
        let mut incomplete = false;
        while prepared.peek().is_some() {
            let mut envelopes = Vec::new();
            let mut bytes = 32usize;
            while let Some((op, size)) = prepared.next_if(|(_, size)| {
                envelopes.is_empty() || bytes + size <= MAX_SAFE_PUSH_BODY_BYTES
            }) {
                bytes += size;
                envelopes.push(op);
            }

            let mut requests = VecDeque::from([PushEnvelopesRequest { envelopes }]);
            while let Some(request) = requests.pop_front() {
                if !scope_is_current()? {
                    break 'outbox;
                }
                let sent = &request.envelopes;
                let record_failure = |message: &str| {
                    with_db_value(with_conn, |conn| {
                        record_outbox_attempt(
                            conn,
                            &space.space_id,
                            sent.iter().map(|op| (op.op_id.as_str(), Err(message))),
                        )
                    })
                };
                match transport.push_envelopes(device_token, &request).await {
                    Ok(response) => {
                        let confirmed = with_db_value(with_conn, |conn| {
                            apply_outbox_reply(conn, &space.space_id, sent, &response)
                        })?;
                        summary.ops_pushed += confirmed;
                        if confirmed != sent.len() {
                            incomplete = true;
                            non_fatal_errors.push(format!(
                                "Sync server acknowledged {confirmed} of {} operations",
                                sent.len()
                            ));
                        }
                    }
                    Err(TransportError::PayloadTooLarge(_)) if sent.len() > 1 => {
                        // Retry each item in order, with the same checks as a normal batch.
                        requests.extend(request.envelopes.into_iter().map(|op| {
                            PushEnvelopesRequest {
                                envelopes: vec![op],
                            }
                        }));
                    }
                    Err(TransportError::PayloadTooLarge(message)) => {
                        let error = format!("{OVERSIZED_ERROR_PREFIX} {message}");
                        record_failure(&error)?;
                        non_fatal_errors.push(error);
                    }
                    Err(err) => {
                        // Preserve revocation and retry-after handling even if SQLite failed.
                        if let Err(db_error) = record_failure(&err.to_string()) {
                            log::error!("Failed to record sync outbox retry: {db_error}");
                        }
                        return Err(SyncEngineError::Transport(err));
                    }
                }
            }
        }

        // A full page of missing acknowledgements must not spin in this cycle.
        // Keep those operations for the next cycle and still pull remote changes.
        if incomplete || batch.len() < PUSH_BATCH_SIZE {
            break;
        }
    }

    // 4. Pull every authorized domain page-by-page, committing each page + cursor atomically
    let mut domains = scope.pull_domains();
    domains.extend(
        SyncDomain::KNOWLEDGE
            .into_iter()
            .filter(|d| knowledge_scopes & d.knowledge_bit() != 0),
    );
    for domain in domains {
        let mut cursor = match domain {
            SyncDomain::Stats => space.stats_cursor,
            SyncDomain::History => space.history_cursor,
            SyncDomain::Edits => space.edits_cursor,
            _ => with_db_value(with_conn, |conn| {
                conn.query_row(
                    "SELECT cursor FROM knowledge_scope WHERE space=? AND domain=?",
                    params![space.space_id, domain.as_str()],
                    |r| r.get(0),
                )
                .map_err(StorageError::from)
            })?,
        };
        let cursor_col = match domain {
            SyncDomain::Stats => "stats_cursor",
            SyncDomain::History => "history_cursor",
            SyncDomain::Edits => "edits_cursor",
            _ => "",
        };

        let limit = if domain == SyncDomain::History {
            voicex_sync_protocol::MAX_PULL_LIMIT
        } else {
            DEFAULT_PULL_LIMIT
        };
        loop {
            let page = transport
                .pull_envelopes(device_token, domain, cursor, limit)
                .await?;

            // Decrypt the entire page before opening the SQLite write transaction.
            let mut decrypted_stats = Vec::new();
            let mut decrypted_ops = Vec::new();
            let mut knowledge_ops = Vec::new();
            for item in &page.items {
                let plaintext = decrypt_envelope(
                    master_key,
                    EnvelopeContext {
                        account_id: &space.account_id,
                        space_id: &space.space_id,
                        domain: item.domain,
                        object_id: &item.object_id,
                        revision: item.revision,
                        op_id: &item.op_id,
                    },
                    &item.nonce,
                    &item.ciphertext,
                )?;
                match item.domain {
                    SyncDomain::Stats => {
                        let shard: StatsShardPayload =
                            serde_json::from_slice(&plaintext).map_err(|e| {
                                SyncEngineError::Storage(StorageError::SerializeFailed(
                                    e.to_string(),
                                ))
                            })?;
                        // Never let an older/echoed remote copy overwrite our own live local totals.
                        let shard_owner = match &shard {
                            StatsShardPayload::Totals(t) => &t.device_id,
                            StatsShardPayload::DailyMonth(d) => &d.device_id,
                        };
                        if shard_owner != &space.device_id {
                            decrypted_stats.push(shard);
                        }
                    }
                    SyncDomain::Dictionary | SyncDomain::Rules | SyncDomain::Prompts => {
                        let op = serde_json::from_slice(&plaintext)
                            .map_err(|e| StorageError::SerializeFailed(e.to_string()))?;
                        knowledge_ops.push((&item.op_id, op));
                    }
                    SyncDomain::History | SyncDomain::Edits => {
                        let op: HistoryOpPayload =
                            serde_json::from_slice(&plaintext).map_err(|e| {
                                SyncEngineError::Storage(StorageError::SerializeFailed(
                                    e.to_string(),
                                ))
                            })?;
                        decrypted_ops.push(op);
                    }
                }
            }

            let next_cursor = page.next_cursor;
            with_conn(&|conn| {
                let tx = conn.unchecked_transaction()?;
                for shard in &decrypted_stats {
                    match shard {
                        StatsShardPayload::Totals(t) => {
                            apply_remote_stats_totals_tx(&tx, &space.space_id, t)?;
                        }
                        StatsShardPayload::DailyMonth(d) => {
                            apply_remote_stats_daily_month_tx(&tx, &space.space_id, d)?;
                        }
                    }
                }
                for op in &decrypted_ops {
                    apply_remote_history_op_tx(
                        &tx,
                        &space.space_id,
                        &space.device_id,
                        op,
                        text_retention_days,
                    )?;
                }
                if domain.knowledge_bit() != 0 {
                    for (id, op) in &knowledge_ops {
                        super::knowledge::apply(&tx, &space.space_id, domain, id, op)?;
                    }
                    if !knowledge_ops.is_empty() {
                        let mut settings = storage::read_settings_for_update(&tx)?;
                        super::knowledge::project(&tx, &space.space_id, domain, &mut settings)?;
                        storage::write_settings_in(&tx, &settings)?;
                    }
                    tx.execute("UPDATE knowledge_scope SET cursor=MAX(cursor,?) WHERE space=? AND domain=?",params![next_cursor,space.space_id,domain.as_str()])?;
                    tx.commit()?;
                    if !knowledge_ops.is_empty() {
                        super::engine::knowledge_projected();
                    }
                    return Ok(());
                }
                tx.execute(
                    &format!(
                        "UPDATE sync_spaces SET {cursor_col} = MAX({cursor_col}, ?2), updated_at = ?3 WHERE space_id = ?1"
                    ),
                    params![space.space_id, next_cursor, Utc::now().to_rfc3339()],
                )?;
                tx.commit().map_err(StorageError::from)
            })?;

            // S8: Clean up local audio files for any remote deletions applied in this page.
            let _ = with_conn(&|conn| {
                let _ = flush_pending_audio_deletes_in(conn)?;
                Ok(())
            });

            match domain {
                SyncDomain::Stats => summary.stats_pulled += page.items.len(),
                SyncDomain::History => summary.history_pulled += page.items.len(),
                SyncDomain::Edits => summary.edits_pulled += page.items.len(),
                _ => summary.knowledge_pulled += page.items.len(),
            }

            cursor = next_cursor;
            if !page.has_more {
                break;
            }
        }
    }

    // Retry any previously deferred local audio deletions even when no new pages arrived.
    let _ = with_conn(&|conn| {
        let _ = flush_pending_audio_deletes_in(conn)?;
        Ok(())
    });

    if !non_fatal_errors.is_empty() {
        return Err(SyncEngineError::InvalidState(non_fatal_errors.join("; ")));
    }

    Ok(summary)
}

/// Explicitly import surviving local edits on already-shared dictations into
/// the v2 `edits` outbox (Section 2.1: separate opt-in from enabling edits sync).
pub fn import_existing_edits_in(conn: &Connection) -> Result<usize, StorageError> {
    let Some(space) = active_space_in(conn)? else {
        return Err(StorageError::InvalidInput(
            "No active Sync v2 space configured".into(),
        ));
    };
    if !space.scope_config().effective_edits() {
        return Err(StorageError::InvalidInput(
            "Enable history and edits sync before importing existing edits".into(),
        ));
    }

    let tx = conn.unchecked_transaction()?;
    let imported = import_existing_edits_tx(&tx, &space)?;
    tx.commit()?;
    Ok(imported)
}

/// Resolve a concurrent manual edit conflict by writing a new manual version
/// (or `ManualRestore` when `chosen_text` is `None` or equals original output)
/// whose `parent_edit_ids` covers every active head (or the explicit visible heads
/// captured by the UI when the dialog opened, S3).
pub fn resolve_edit_conflict_in(
    conn: &Connection,
    record_id: &str,
    chosen_text: Option<&str>,
) -> Result<(), StorageError> {
    resolve_edit_conflict_with_parents_in(conn, record_id, chosen_text, None)
}

pub use super::edit_resolution::resolve_edit_conflict_with_parents_in;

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
        .map(|opt| opt.is_some())
        .unwrap_or(false);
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
