//! Tauri background service and host-specific hooks for the shared Sync V2 engine.
pub use super::cycle::*;
use super::credentials::{
    current_machine_fingerprint, CredentialStore, DeviceIdentityStore, ResolvedDeviceIdentity,
};
use super::store::{active_space_in, flush_pending_audio_deletes_in};
use super::transport::{SelfHostTransport, SyncTransport, TransportError};
use crate::storage::{self, StorageError};
use chrono::Utc;
use futures_util::StreamExt;
use rusqlite::{params, Connection, OptionalExtension};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub(crate) static KNOWLEDGE_GENERATION: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

pub(super) fn knowledge_projected() {
    storage::invalidate_settings_cache();
    KNOWLEDGE_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Release);
}

/// Run one complete push + pull synchronization cycle for the active sync space.
pub async fn sync_once<F, T>(
    with_conn: F,
    creds: &CredentialStore,
    transport: &T,
    text_retention_days: u32,
) -> Result<SyncCycleSummary, SyncEngineError>
where
    F: Fn(&dyn Fn(&Connection) -> Result<(), StorageError>) -> Result<(), StorageError>,
    T: SyncTransport,
{
    super::cycle::sync_once(
        with_conn,
        creds,
        transport,
        text_retention_days,
        flush_pending_audio_deletes_in,
    )
    .await
}

/// Tauri-managed background Sync v2 service.
#[derive(Clone)]
pub struct SyncV2Service {
    inner: Arc<Mutex<SyncV2ServiceInner>>,
    /// Serializes background sync cycles, manual `sync_v2_sync_now`, and scope updates (S5/N2).
    sync_lock: Arc<tokio::sync::Mutex<()>>,
}

impl Default for SyncV2Service {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(SyncV2ServiceInner::default())),
            sync_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }
}

#[derive(Default)]
struct SyncV2ServiceInner {
    app_handle: Option<AppHandle>,
    data_dir: Option<PathBuf>,
    cancel: Option<CancellationToken>,
    flush_tx: Option<mpsc::UnboundedSender<()>>,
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
) -> Result<ResolvedDeviceIdentity, SyncEngineError> {
    let db_device_id: Option<String> = conn
        .query_row(
            "SELECT value FROM user_config WHERE key = 'sync_device_id' LIMIT 1",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(StorageError::from)?
        .filter(|s| !s.trim().is_empty())
        .or_else(|| active_space_in(conn).ok().flatten().map(|s| s.device_id));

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

impl SyncV2Service {
    pub fn init(&self, app_handle: &AppHandle, app_data_dir: PathBuf) {
        let fp = current_machine_fingerprint();
        match storage::with_db(|conn| {
            reconcile_startup_device_identity_in(conn, &app_data_dir, &fp)
                .map_err(|e| StorageError::QueryFailed(e.to_string()))
        }) {
            Ok(resolved) if resolved.rotated_for_new_install => {
                log::warn!(
                    "[sync-v2] S4 detected cloned database/data directory on startup; rotated device_id to {} and disabled cloned sync spaces",
                    resolved.device_id
                );
            }
            Ok(_) => {}
            Err(err) => {
                log::warn!("[sync-v2] failed to reconcile startup device identity: {err}");
                return;
            }
        }
        {
            let mut inner = self.inner.lock().expect("sync_v2 lock");
            inner.app_handle = Some(app_handle.clone());
            inner.data_dir = Some(app_data_dir.clone());
        }
    }

    pub fn data_dir(&self) -> Result<PathBuf, String> {
        let inner = self.inner.lock().expect("sync_v2 lock");
        inner
            .data_dir
            .clone()
            .ok_or_else(|| "SyncV2Service not initialized".to_string())
    }

    pub fn credential_store(&self) -> Result<CredentialStore, String> {
        Ok(CredentialStore::in_data_dir(&self.data_dir()?))
    }

    pub fn sync_lock(&self) -> Arc<tokio::sync::Mutex<()>> {
        Arc::clone(&self.sync_lock)
    }

    pub fn start_if_active(&self) {
        let active = storage::with_db(active_space_in).ok().flatten();
        if active.is_some_and(|s| s.status != "disabled" && s.status != "revoked") {
            self.restart_worker();
        } else {
            self.stop();
        }
    }

    pub fn restart_worker(&self) {
        let mut inner = self.inner.lock().expect("sync_v2 lock");
        if let Some(cancel) = inner.cancel.take() {
            cancel.cancel();
        }
        let Some(app) = inner.app_handle.clone() else {
            return;
        };
        let Some(data_dir) = inner.data_dir.clone() else {
            return;
        };
        let cancel = CancellationToken::new();
        let (tx, rx) = mpsc::unbounded_channel();
        inner.cancel = Some(cancel.clone());
        inner.flush_tx = Some(tx);
        drop(inner);

        tauri::async_runtime::spawn(run_background_loop(
            app,
            data_dir,
            cancel,
            rx,
            Arc::clone(&self.sync_lock),
        ));
    }

    pub fn stop(&self) {
        let mut inner = self.inner.lock().expect("sync_v2 lock");
        if let Some(cancel) = inner.cancel.take() {
            cancel.cancel();
        }
        inner.flush_tx = None;
    }

    pub fn notify_local_change(&self) {
        let inner = self.inner.lock().expect("sync_v2 lock");
        if let Some(tx) = inner.flush_tx.as_ref() {
            let _ = tx.send(());
        }
    }

    pub fn emit_status(&self) {
        let (app, data_dir) = {
            let inner = self.inner.lock().expect("sync_v2 lock");
            (inner.app_handle.clone(), inner.data_dir.clone())
        };
        if let (Some(app), Some(data_dir)) = (app, data_dir) {
            emit_v2_status(&app, &data_dir);
        }
    }
}

fn emit_v2_status(app: &AppHandle, data_dir: &PathBuf) {
    let creds = CredentialStore::in_data_dir(data_dir);
    let device_id = storage::get_or_create_device_id().unwrap_or_default();
    if let Ok(snapshot) = storage::with_db(|conn| get_status_snapshot_in(conn, &creds, &device_id)) {
        let _ = app.emit("sync_v2:state", snapshot);
    }
}

async fn run_background_loop(
    app: AppHandle,
    data_dir: PathBuf,
    cancel: CancellationToken,
    mut flush_rx: mpsc::UnboundedReceiver<()>,
    sync_lock: Arc<tokio::sync::Mutex<()>>,
) {
    let creds = CredentialStore::in_data_dir(&data_dir);

    // Spawn SSE watcher that pokes `sse_notify_tx` whenever the server broadcasts a change.
    let (sse_tx, mut sse_rx) = mpsc::unbounded_channel::<()>();
    let sse_cancel = cancel.clone();
    let sse_creds = creds.clone();
    tauri::async_runtime::spawn(async move {
        let mut backoff_secs = 2u64;
        while !sse_cancel.is_cancelled() {
            let space = storage::with_db(active_space_in).ok().flatten();
            let Some(space) = space else {
                break;
            };
            if space.status == "disabled" || space.status == "revoked" {
                break;
            }
            let token = match sse_creds.get(&space.space_id) {
                Ok(Some(c)) => c.device_token,
                _ => {
                    tokio::select! {
                        _ = sse_cancel.cancelled() => break,
                        _ = tokio::time::sleep(Duration::from_secs(10)) => continue,
                    }
                }
            };
            let transport = match SelfHostTransport::new(&space.server_url) {
                Ok(t) => t,
                Err(_) => break,
            };

            match transport.subscribe_sse(&token).await {
                Ok(resp) => {
                    backoff_secs = 2;
                    let _ = sse_tx.send(()); // Catch up on reconnect
                    let mut stream = resp.bytes_stream();
                    loop {
                        tokio::select! {
                            _ = sse_cancel.cancelled() => return,
                            item = stream.next() => match item {
                                Some(Ok(bytes)) => {
                                    if bytes.windows(6).any(|w| w == b"notify") {
                                        let _ = sse_tx.send(());
                                    }
                                }
                                Some(Err(_)) | None => break,
                            }
                        }
                    }
                }
                Err(TransportError::DeviceRevoked(_)) => break,
                Err(_) => {}
            }

            tokio::select! {
                _ = sse_cancel.cancelled() => break,
                _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {
                    backoff_secs = (backoff_secs * 2).min(60);
                }
            }
        }
    });

    // Trigger immediate initial cycle + react to local changes / SSE notify / periodic poll.
    let mut periodic = tokio::time::interval(Duration::from_secs(60));
    periodic.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut sse_alive = true;

    loop {
        let guard = sync_lock.lock().await;
        if cancel.is_cancelled() {
            break;
        }
        let space = storage::with_db(active_space_in).ok().flatten();
        let Some(space) = space else {
            cancel.cancel();
            break;
        };
        if space.status == "disabled" || space.status == "revoked" {
            cancel.cancel();
            break;
        }

        if let Ok(transport) = SelfHostTransport::new(&space.server_url) {
            let retention_days = storage::get_settings_cached()
                .map(|s| s.text_retention_days)
                .unwrap_or(0);
            let generation = KNOWLEDGE_GENERATION.load(std::sync::atomic::Ordering::Relaxed);
            let res = sync_once(|f| storage::with_db(f), &creds, &transport, retention_days).await;
            if generation != KNOWLEDGE_GENERATION.load(std::sync::atomic::Ordering::Relaxed) {
                crate::commands::settings::knowledge_changed(&app);
            }
            emit_v2_status(&app, &data_dir);
            match res {
                Ok(summary) => {
                    if summary.stats_pulled > 0
                        || summary.history_pulled > 0
                        || summary.edits_pulled > 0
                    {
                        let _ = app.emit(
                            "history:updated",
                            serde_json::json!({ "source": "sync_v2" }),
                        );
                    }
                }
                Err(SyncEngineError::Transport(TransportError::RateLimited { retry_after })) => {
                    drop(guard);
                    let _ = app.emit(
                        "history:updated",
                        serde_json::json!({ "source": "sync_v2" }),
                    );
                    tokio::select! {
                        _ = cancel.cancelled() => break,
                        _ = tokio::time::sleep(retry_after) => continue,
                    }
                }
                Err(SyncEngineError::Transport(TransportError::DeviceRevoked(_))) => {
                    cancel.cancel();
                    break;
                }
                Err(_) => {}
            }
        }

        drop(guard);

        // S7: Explicitly handle closed channels so an exited SSE task never busy-loops.
        tokio::select! {
            _ = cancel.cancelled() => break,
            msg = flush_rx.recv() => {
                if msg.is_none() {
                    break;
                }
                while flush_rx.try_recv().is_ok() {}
            }
            msg = sse_rx.recv(), if sse_alive => {
                if msg.is_none() {
                    sse_alive = false;
                } else {
                    while sse_rx.try_recv().is_ok() {}
                }
            }
            _ = periodic.tick() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::HistoryRecord;
    use crate::sync_v2::credentials::SpaceCredentials;
    use crate::sync_v2::crypto::MasterKey;
    use crate::sync_v2::cycle::{with_db_value, OVERSIZED_ERROR_PREFIX, PUSH_BATCH_SIZE};
    use crate::sync_v2::payloads::StatsShardPayload;
    use crate::sync_v2::store::{
        build_local_totals_shard_in, bump_local_stats_shard_tx, init_schema,
        list_edit_conflict_alternatives_in, on_local_edit_applied_tx, on_local_history_deleted_tx,
        on_local_history_inserted_tx, update_sync_scope_tx, upsert_sync_space_tx,
    };
    use crate::sync_v2::transport::BoxFuture;
    use std::collections::{HashMap, HashSet, VecDeque};
    use voicex_sync_protocol::{
        AccountInfoResponse, DeviceInfo, DeviceUpdateRequest, EditKind, EnvelopeItem, EnvelopeResult,
        EnvelopeStatus, PairRedeemRequest, PairRedeemResponse, PullEnvelopesResponse,
        PushEnvelopesRequest, PushEnvelopesResponse, SyncDomain, MAX_PUSH_BODY_BYTES,
    };

    #[test]
    fn sync_database_adapter_distinguishes_missing_rows_and_failed_callbacks() {
        let conn = Connection::open_in_memory().unwrap();
        let db = |f: &dyn Fn(&Connection) -> Result<(), StorageError>| f(&conn);
        assert_eq!(with_db_value(&db, |_| Ok(None::<String>)).unwrap(), None);
        let err = with_db_value(&db, |_| Err::<(), _>(StorageError::NotInitialized)).unwrap_err();
        assert!(matches!(err, StorageError::NotInitialized));
        assert!(with_db_value(&|_| Ok(()), |_| Ok(1)).is_err());
        assert!(with_db_value(
            &|f| {
                f(&conn)?;
                f(&conn)
            },
            |_| Ok(1)
        )
        .is_err());
        let failure = with_db_value(
            &|f| {
                f(&conn)?;
                Err(StorageError::NotInitialized)
            },
            |_| Ok(1),
        );
        assert!(matches!(failure, Err(StorageError::NotInitialized)));
    }

    /// Deterministic in-memory v2 server transport implementing exact server
    /// semantics (single-use pairing, revocation, idempotent op_id, monotonic
    /// stats_shards, superseded skipping, and per-domain cursor pagination).
    #[derive(Default)]
    struct MockV2Server {
        state: Mutex<MockServerState>,
    }

    #[derive(Default)]
    struct MockServerState {
        server_id: String,
        account_id: String,
        key_check_tag: Option<String>,
        next_seq: i64,
        limit_next_history_continuation: bool,
        outbox_replies: VecDeque<Result<PushEnvelopesResponse, TransportError>>,
        pairing_codes: HashSet<String>,
        tokens: HashMap<String, (String, bool)>, // token -> (device_id, revoked)
        devices: HashMap<String, DeviceInfo>,
        envelopes: Vec<(EnvelopeItem, bool)>, // (item, superseded)
        op_id_to_seq: HashMap<String, i64>,
        stats_revs: HashMap<(String, String), (i64, i64)>, // (dev, shard) -> (rev, seq)
    }

    impl MockV2Server {
        fn new() -> Self {
            let s = Self::default();
            {
                let mut g = s.state.lock().unwrap();
                g.server_id = "srv-test".into();
                g.account_id = "acc-test".into();
            }
            s
        }

        fn queue_reply(&self, reply: Result<PushEnvelopesResponse, TransportError>) {
            self.state.lock().unwrap().outbox_replies.push_back(reply);
        }

        fn issue_code(&self, code: &str) {
            self.state
                .lock()
                .unwrap()
                .pairing_codes
                .insert(code.to_string());
        }

        fn revoke(&self, device_id: &str) {
            let mut g = self.state.lock().unwrap();
            for (_, (did, revoked)) in g.tokens.iter_mut() {
                if did == device_id {
                    *revoked = true;
                }
            }
            if let Some(d) = g.devices.get_mut(device_id) {
                d.revoked_at = Some(Utc::now().to_rfc3339());
            }
        }

        fn auth_device(&self, token: &str) -> Result<String, TransportError> {
            let g = self.state.lock().unwrap();
            match g.tokens.get(token) {
                Some((did, false)) => Ok(did.clone()),
                Some((_, true)) => Err(TransportError::DeviceRevoked("revoked".into())),
                None => Err(TransportError::Unauthorized("bad token".into())),
            }
        }
    }

    impl SyncTransport for MockV2Server {
        fn server_url(&self) -> &str {
            "http://mock"
        }

        fn pair_redeem<'a>(
            &'a self,
            req: &'a PairRedeemRequest,
        ) -> BoxFuture<'a, Result<PairRedeemResponse, TransportError>> {
            Box::pin(async move {
                let mut g = self.state.lock().unwrap();
                if !g.pairing_codes.remove(&req.pairing_code) {
                    return Err(TransportError::PairingInvalidOrExpired("used".into()));
                }
                let token = format!("tok-{}", req.device_id);
                g.tokens.insert(token.clone(), (req.device_id.clone(), false));
                g.devices.insert(
                    req.device_id.clone(),
                    DeviceInfo {
                        knowledge_scopes: 0,
                        device_id: req.device_id.clone(),
                        device_name: req.device_name.clone(),
                        platform: req.platform.clone(),
                        app_version: req.app_version.clone(),
                        allow_stats: true,
                        allow_history: true,
                        allow_edits: true,
                        last_seen_at: Utc::now().to_rfc3339(),
                        revoked_at: None,
                    },
                );
                Ok(PairRedeemResponse {
                    account_id: g.account_id.clone(),
                    server_id: g.server_id.clone(),
                    device_id: req.device_id.clone(),
                    device_token: token,
                    key_check_tag: g.key_check_tag.clone(),
                })
            })
        }

        fn create_pairing_code<'a>(
            &'a self,
            device_token: &'a str,
            ttl_minutes: Option<i64>,
        ) -> BoxFuture<'a, Result<voicex_sync_protocol::CreatePairingCodeResponse, TransportError>>
        {
            Box::pin(async move {
                let _ = self.auth_device(device_token)?;
                let mut g = self.state.lock().unwrap();
                let code = format!("VXP2-MOCK-{}", uuid::Uuid::new_v4().simple());
                g.pairing_codes.insert(code.clone());
                let expires_at =
                    (Utc::now() + chrono::Duration::minutes(ttl_minutes.unwrap_or(15))).to_rfc3339();
                Ok(voicex_sync_protocol::CreatePairingCodeResponse {
                    pairing_code: code,
                    expires_at,
                })
            })
        }

        fn get_account<'a>(
            &'a self,
            device_token: &'a str,
        ) -> BoxFuture<'a, Result<AccountInfoResponse, TransportError>> {
            Box::pin(async move {
                let _ = self.auth_device(device_token)?;
                let g = self.state.lock().unwrap();
                Ok(AccountInfoResponse {
                    account_id: g.account_id.clone(),
                    server_id: g.server_id.clone(),
                    latest_seq: g.next_seq,
                    key_check_tag: g.key_check_tag.clone(),
                    devices: g.devices.values().cloned().collect(),
                })
            })
        }

        fn update_device<'a>(
            &'a self,
            device_token: &'a str,
            device_id: &'a str,
            req: &'a DeviceUpdateRequest,
        ) -> BoxFuture<'a, Result<DeviceInfo, TransportError>> {
            Box::pin(async move {
                let authed = self.auth_device(device_token)?;
                if authed != device_id {
                    return Err(TransportError::ScopeForbidden("wrong device".into()));
                }
                let mut g = self.state.lock().unwrap();
                if let Some(tag) = &req.key_check_tag {
                    if g.key_check_tag.is_none() {
                        g.key_check_tag = Some(tag.clone());
                    }
                }
                let info = DeviceInfo {
                    knowledge_scopes: req
                        .knowledge_scopes
                        .unwrap_or(g.devices[device_id].knowledge_scopes),
                    device_id: device_id.to_string(),
                    device_name: req.device_name.clone(),
                    platform: req.platform.clone(),
                    app_version: req.app_version.clone(),
                    allow_stats: req.allow_stats,
                    allow_history: req.allow_history,
                    allow_edits: req.allow_edits,
                    last_seen_at: Utc::now().to_rfc3339(),
                    revoked_at: None,
                };
                g.devices.insert(device_id.to_string(), info.clone());
                Ok(info)
            })
        }

        fn push_envelopes<'a>(
            &'a self,
            device_token: &'a str,
            req: &'a PushEnvelopesRequest,
        ) -> BoxFuture<'a, Result<PushEnvelopesResponse, TransportError>> {
            Box::pin(async move {
                let device_id = self.auth_device(device_token)?;
                let mut g = self.state.lock().unwrap();
                if req
                    .envelopes
                    .iter()
                    .all(|sub| sub.domain != SyncDomain::Stats)
                {
                    if let Some(reply) = g.outbox_replies.pop_front() {
                        return reply;
                    }
                }
                let mut results = Vec::new();
                for sub in &req.envelopes {
                    if let Some(&seq) = g.op_id_to_seq.get(&sub.op_id) {
                        results.push(EnvelopeResult {
                            op_id: sub.op_id.clone(),
                            status: EnvelopeStatus::Duplicate,
                            seq,
                        });
                        continue;
                    }
                    if sub.domain == SyncDomain::Stats {
                        let (_, shard_key) =
                            voicex_sync_protocol::parse_stats_object_id(&sub.object_id).unwrap();
                        let key = (device_id.clone(), shard_key.to_string());
                        if let Some(&(cur_rev, cur_seq)) = g.stats_revs.get(&key) {
                            if sub.revision <= cur_rev {
                                results.push(EnvelopeResult {
                                    op_id: sub.op_id.clone(),
                                    status: EnvelopeStatus::StaleIgnored,
                                    seq: cur_seq,
                                });
                                continue;
                            }
                            for (it, sup) in g.envelopes.iter_mut() {
                                if it.seq == cur_seq {
                                    *sup = true;
                                }
                            }
                        }
                        g.next_seq += 1;
                        let seq = g.next_seq;
                        g.stats_revs.insert(key, (sub.revision, seq));
                        g.op_id_to_seq.insert(sub.op_id.clone(), seq);
                        g.envelopes.push((
                            EnvelopeItem {
                                seq,
                                op_id: sub.op_id.clone(),
                                domain: sub.domain,
                                device_id: device_id.clone(),
                                object_id: sub.object_id.clone(),
                                revision: sub.revision,
                                nonce: sub.nonce.clone(),
                                ciphertext: sub.ciphertext.clone(),
                                created_at: Utc::now().to_rfc3339(),
                            },
                            false,
                        ));
                        results.push(EnvelopeResult {
                            op_id: sub.op_id.clone(),
                            status: EnvelopeStatus::Accepted,
                            seq,
                        });
                        continue;
                    }

                    g.next_seq += 1;
                    let seq = g.next_seq;
                    g.op_id_to_seq.insert(sub.op_id.clone(), seq);
                    g.envelopes.push((
                        EnvelopeItem {
                            seq,
                            op_id: sub.op_id.clone(),
                            domain: sub.domain,
                            device_id: device_id.clone(),
                            object_id: sub.object_id.clone(),
                            revision: 0,
                            nonce: sub.nonce.clone(),
                            ciphertext: sub.ciphertext.clone(),
                            created_at: Utc::now().to_rfc3339(),
                        },
                        false,
                    ));
                    results.push(EnvelopeResult {
                        op_id: sub.op_id.clone(),
                        status: EnvelopeStatus::Accepted,
                        seq,
                    });
                }
                Ok(PushEnvelopesResponse {
                    results,
                    latest_seq: g.next_seq,
                })
            })
        }

        fn pull_envelopes<'a>(
            &'a self,
            device_token: &'a str,
            domain: SyncDomain,
            since: i64,
            limit: usize,
        ) -> BoxFuture<'a, Result<PullEnvelopesResponse, TransportError>> {
            Box::pin(async move {
                let _ = self.auth_device(device_token)?;
                let mut g = self.state.lock().unwrap();
                if domain == SyncDomain::History && since > 0 && g.limit_next_history_continuation {
                    g.limit_next_history_continuation = false;
                    return Err(TransportError::RateLimited {
                        retry_after: Duration::from_secs(60),
                    });
                }
                let matching: Vec<EnvelopeItem> = g
                    .envelopes
                    .iter()
                    .filter(|(it, sup)| !sup && it.domain == domain && it.seq > since)
                    .map(|(it, _)| it.clone())
                    .collect();
                let has_more = matching.len() > limit;
                let items: Vec<EnvelopeItem> = matching.into_iter().take(limit).collect();
                let next_cursor = if has_more {
                    items.last().map(|i| i.seq).unwrap_or(since)
                } else {
                    items
                        .last()
                        .map(|i| i.seq)
                        .unwrap_or(since)
                        .max(g.next_seq)
                };
                Ok(PullEnvelopesResponse {
                    items,
                    next_cursor,
                    has_more,
                })
            })
        }
    }

    struct TestClient {
        device_id: String,
        conn: Mutex<Connection>,
        creds: CredentialStore,
        _dir: tempfile::TempDir,
    }

    impl TestClient {
        fn new(device_id: &str) -> Self {
            let dir = tempfile::TempDir::new().unwrap();
            let conn = Connection::open_in_memory().unwrap();
            conn.execute_batch(
                r#"
                CREATE TABLE history_record (
                    id TEXT PRIMARY KEY, timestamp TEXT NOT NULL, text TEXT NOT NULL,
                    original_text TEXT, ai_correction_applied INTEGER DEFAULT 0, llm_invoked INTEGER DEFAULT 0,
                    mode TEXT NOT NULL, duration_ms INTEGER NOT NULL, audio_path TEXT,
                    is_final INTEGER DEFAULT 1, error_code INTEGER DEFAULT 0, error_message TEXT,
                    source_device_id TEXT, asr_model_name TEXT, llm_model_name TEXT,
                    edited_text TEXT, edit_source TEXT, edited_at TEXT,
                    target_app_platform TEXT, target_app_key TEXT, target_app_name TEXT
                );
                CREATE TABLE usage_stats (
                    id INTEGER PRIMARY KEY CHECK (id = 1), total_duration_ms INTEGER DEFAULT 0,
                    total_characters INTEGER DEFAULT 0, llm_correction_count INTEGER DEFAULT 0,
                    last_updated TEXT, total_recording_count INTEGER DEFAULT 0,
                    tts_read_count INTEGER DEFAULT 0, tts_translate_count INTEGER DEFAULT 0,
                    tts_characters INTEGER DEFAULT 0, tts_duration_ms INTEGER DEFAULT 0, tts_llm_count INTEGER DEFAULT 0
                );
                INSERT INTO usage_stats (id) VALUES (1);
                CREATE TABLE device_usage_stats (
                    device_id TEXT PRIMARY KEY, total_duration_ms INTEGER DEFAULT 0,
                    total_characters INTEGER DEFAULT 0, llm_correction_count INTEGER DEFAULT 0,
                    last_updated TEXT, total_recording_count INTEGER DEFAULT 0,
                    tts_read_count INTEGER DEFAULT 0, tts_translate_count INTEGER DEFAULT 0,
                    tts_characters INTEGER DEFAULT 0, tts_duration_ms INTEGER DEFAULT 0, tts_llm_count INTEGER DEFAULT 0
                );
                CREATE TABLE daily_usage_stats (
                    device_id TEXT NOT NULL, local_date TEXT NOT NULL, feature_kind TEXT NOT NULL,
                    platform TEXT NOT NULL, app_key TEXT NOT NULL, app_name TEXT NOT NULL,
                    usage_count INTEGER NOT NULL DEFAULT 0, total_characters INTEGER NOT NULL DEFAULT 0,
                    total_duration_ms INTEGER NOT NULL DEFAULT 0, llm_count INTEGER NOT NULL DEFAULT 0,
                    last_used_at TEXT NOT NULL,
                    PRIMARY KEY (device_id, local_date, feature_kind, platform, app_key)
                );
                CREATE TABLE user_config (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                CREATE TABLE device_registry (device_id TEXT PRIMARY KEY, device_name TEXT NOT NULL, updated_at TEXT NOT NULL);
                "#,
            )
            .unwrap();
            crate::post_edit::records::create_schema(&conn).unwrap();
            conn.execute(
                "INSERT INTO user_config (key, value) VALUES ('sync_device_id', ?1)",
                params![device_id],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO device_usage_stats (device_id) VALUES (?1)",
                params![device_id],
            )
            .unwrap();
            init_schema(&conn).unwrap();
            let creds = CredentialStore::in_data_dir(dir.path());
            Self {
                device_id: device_id.to_string(),
                conn: Mutex::new(conn),
                creds,
                _dir: dir,
            }
        }

        fn with_db(&self, f: &dyn Fn(&Connection) -> Result<(), StorageError>) -> Result<(), StorageError> {
            let g = self.conn.lock().unwrap();
            f(&g)
        }

        async fn paired_history(server: &MockV2Server, records: &[&str]) -> Self {
            let client = Self::new("source");
            server.issue_code("pair");
            pair_space(
                |f| client.with_db(f),
                &client.creds,
                server,
                "http://mock",
                "pair",
                "source",
                "Source",
                None,
                true,
                false,
            )
            .await
            .unwrap();
            for id in records {
                client.dictate(id, "test", "2026-12-12T01:00:00Z", "2026-12-12");
            }
            client
        }

        fn pending(&self) -> Vec<(String, i64)> {
            let conn = self.conn.lock().unwrap();
            let mut stmt = conn
                .prepare("SELECT record_id, attempt_count FROM sync_outbox_ops ORDER BY record_id")
                .unwrap();
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        }

        async fn sync(&self, server: &MockV2Server) -> Result<SyncCycleSummary, SyncEngineError> {
            sync_once(|f| self.with_db(f), &self.creds, server, 0).await
        }

        fn dictate(&self, id: &str, text: &str, timestamp: &str, local_date: &str) {
            let rec = HistoryRecord {
                id: id.to_string(),
                timestamp: timestamp.to_string(),
                text: text.to_string(),
                original_text: None,
                ai_correction_applied: true,
                llm_invoked: true,
                mode: "assistant_hands_free".to_string(),
                duration_ms: 1500,
                audio_path: None,
                is_final: true,
                error_code: 0,
                error_message: None,
                source_device_id: Some(self.device_id.clone()),
                source_device_name: None,
                asr_model_name: Some("Qwen / flash".to_string()),
                llm_model_name: Some("DeepSeek / flash".to_string()),
                edited_text: None,
                target_app_platform: Some("macos".to_string()),
                target_app_key: Some("com.apple.Notes".to_string()),
                target_app_name: Some("Notes".to_string()),
                has_edit_conflict: false,
                active_edit_id: None,
            };
            let g = self.conn.lock().unwrap();
            let tx = g.unchecked_transaction().unwrap();
            tx.execute(
                "INSERT INTO history_record (id, timestamp, text, ai_correction_applied, llm_invoked, mode, duration_ms, source_device_id, asr_model_name, llm_model_name, target_app_platform, target_app_key, target_app_name)
                 VALUES (?1, ?2, ?3, 1, 1, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    rec.id, rec.timestamp, rec.text, rec.mode, rec.duration_ms, rec.source_device_id,
                    rec.asr_model_name, rec.llm_model_name, rec.target_app_platform, rec.target_app_key, rec.target_app_name
                ],
            )
            .unwrap();
            tx.execute(
                "UPDATE device_usage_stats SET total_recording_count = total_recording_count + 1, total_characters = total_characters + ?2, total_duration_ms = total_duration_ms + ?3, llm_correction_count = llm_correction_count + 1 WHERE device_id = ?1",
                params![self.device_id, text.chars().count() as i64, rec.duration_ms],
            )
            .unwrap();
            on_local_history_inserted_tx(&tx, &rec, local_date).unwrap();
            tx.commit().unwrap();
        }
    }

    fn reply(results: &[(&str, EnvelopeStatus)]) -> PushEnvelopesResponse {
        PushEnvelopesResponse {
            results: results
                .iter()
                .map(|(id, status)| EnvelopeResult {
                    op_id: format!("create:{id}"),
                    status: *status,
                    seq: 1,
                })
                .collect(),
            latest_seq: 1,
        }
    }

    #[tokio::test]
    async fn outbox_only_removes_confirmed_operations_in_the_sent_batch() {
        use EnvelopeStatus::{Accepted, Duplicate, StaleIgnored};
        let server = MockV2Server::new();
        let client = TestClient::paired_history(&server, &["a", "b", "c", "other", "held"]).await;
        client
            .conn
            .lock()
            .unwrap()
            .execute_batch(
                "UPDATE sync_outbox_ops SET space_id='another' WHERE record_id='other';
                 UPDATE sync_outbox_ops SET last_error='oversized: held' WHERE record_id='held';",
            )
            .unwrap();
        server.queue_reply(Ok(reply(&[
            ("a", Accepted),
            ("a", Duplicate),
            ("c", StaleIgnored),
            ("other", Accepted),
            ("held", Duplicate),
        ])));
        let result = client.sync(&server).await;
        assert_eq!(
            client.pending(),
            [
                ("b".into(), 1),
                ("c".into(), 1),
                ("held".into(), 0),
                ("other".into(), 0)
            ]
        );
        assert!(matches!(result, Err(SyncEngineError::InvalidState(_))));
        server.queue_reply(Ok(reply(&[
            ("b", Duplicate),
            ("b", Duplicate),
            ("c", Accepted),
        ])));
        assert_eq!(client.sync(&server).await.unwrap().ops_pushed, 2);
        assert_eq!(client.pending(), [("held".into(), 0), ("other".into(), 0)]);
    }

    #[tokio::test]
    async fn outbox_retries_survive_database_reopen_and_a_failed_ack_transaction() {
        let server = MockV2Server::new();
        let client = TestClient::paired_history(&server, &["a", "b"]).await;
        let path = client._dir.path().join("client.db");
        {
            let mut db = client.conn.lock().unwrap();
            db.execute("VACUUM INTO ?1", [path.to_str().unwrap()])
                .unwrap();
            *db = Connection::open(&path).unwrap();
        }
        server.queue_reply(Err(TransportError::Network("offline".into())));
        assert!(matches!(
            client.sync(&server).await,
            Err(SyncEngineError::Transport(TransportError::Network(_)))
        ));
        *client.conn.lock().unwrap() = Connection::open(&path).unwrap();
        let pending = [("a".into(), 1), ("b".into(), 1)];
        assert_eq!(client.pending(), pending);
        client
            .conn
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER fail_second BEFORE DELETE ON sync_outbox_ops
                 WHEN (SELECT COUNT(*) FROM sync_outbox_ops) = 1
                 BEGIN SELECT RAISE(ABORT, 'forced failure'); END;",
            )
            .unwrap();
        assert!(matches!(
            client.sync(&server).await,
            Err(SyncEngineError::Storage(_))
        ));
        assert_eq!(client.pending(), pending);
        client
            .conn
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_second")
            .unwrap();
        // Both were already accepted by the server. Duplicate replies finish the retry.
        assert_eq!(client.sync(&server).await.unwrap().ops_pushed, 2);
        assert!(client.pending().is_empty());
    }

    #[tokio::test]
    async fn outbox_split_replies_only_apply_to_the_current_single_item() {
        let server = MockV2Server::new();
        let client = TestClient::paired_history(&server, &["a", "b"]).await;
        server.state.lock().unwrap().outbox_replies.extend([
            Err(TransportError::PayloadTooLarge("batch".into())),
            Ok(reply(&[("b", EnvelopeStatus::Accepted)])),
            Err(TransportError::PayloadTooLarge("solo".into())),
        ]);
        assert!(client.sync(&server).await.is_err());
        assert_eq!(client.pending(), [("a".into(), 1), ("b".into(), 1)]);
        assert_eq!(client.sync(&server).await.unwrap().ops_pushed, 1);
        assert_eq!(client.pending(), [("b".into(), 1)]);
    }

    #[tokio::test]
    async fn outbox_full_page_without_ack_waits_for_retry_and_respects_revocation() {
        let server = MockV2Server::new();
        let client = TestClient::paired_history(&server, &[]).await;
        for i in 0..PUSH_BATCH_SIZE {
            client.dictate(&i.to_string(), "test", "2026-12-12T01:00:00Z", "2026-12-12");
        }
        server.queue_reply(Ok(reply(&[])));
        assert!(matches!(
            client.sync(&server).await,
            Err(SyncEngineError::InvalidState(_))
        ));
        let pending = client.pending();
        assert_eq!(pending.len(), PUSH_BATCH_SIZE);
        assert!(pending.iter().all(|(_, attempts)| *attempts == 1));

        server.queue_reply(Err(TransportError::DeviceRevoked("revoked".into())));
        assert!(matches!(
            client.sync(&server).await,
            Err(SyncEngineError::Transport(TransportError::DeviceRevoked(_)))
        ));
        assert_eq!(
            client.sync(&server).await.unwrap(),
            SyncCycleSummary::default()
        );
        let retained = client.pending();
        assert_eq!(retained.len(), PUSH_BATCH_SIZE);
        assert!(retained.iter().all(|(_, attempts)| *attempts == 2));
    }

    #[tokio::test]
    async fn outbox_rechecks_scope_before_resending_individually() {
        let server = MockV2Server::new();
        let client = TestClient::paired_history(&server, &["a", "b"]).await;
        server.queue_reply(Err(TransportError::PayloadTooLarge("batch".into())));
        let changed = std::cell::Cell::new(false);
        let summary = sync_once(
            |f| {
                client.with_db(&|conn| {
                    // Change the grant after the failed batch, before the next database access.
                    if server.state.lock().unwrap().outbox_replies.is_empty()
                        && !changed.replace(true)
                    {
                        conn.execute("UPDATE sync_spaces SET scope_version=scope_version+1", [])?;
                    }
                    f(conn)
                })
            },
            &client.creds,
            &server,
            0,
        )
        .await
        .unwrap();
        assert!(changed.get());
        assert_eq!(summary.ops_pushed, 0);
        assert_eq!(client.pending(), [("a".into(), 0), ("b".into(), 0)]);
    }

    #[test]
    fn own_totals_with_an_existing_revision_keep_both_baselines_and_publish_once() {
        let client = TestClient::new("source");
        let conn = client.conn.lock().unwrap();
        conn.execute(
            "UPDATE device_usage_stats SET total_recording_count=12 WHERE device_id='source'",
            [],
        )
        .unwrap();
        let mut server = build_local_totals_shard_in(&conn, "source", 1).unwrap();
        server.dictation.recording_count = 10;
        server.tts.read_count = 3;
        super::super::stats_baseline::reconcile(
            &conn,
            "space",
            "source",
            &StatsShardPayload::Totals(server),
        )
        .unwrap();
        let merged = build_local_totals_shard_in(&conn, "source", 2).unwrap();
        assert_eq!(
            (merged.dictation.recording_count, merged.tts.read_count),
            (12, 3)
        );
        let revisions = || {
            conn.query_row(
                "SELECT local_revision,acked_revision FROM sync_stats_shards",
                [],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )
            .unwrap()
        };
        assert_eq!(revisions(), (2, 1));
        super::super::stats_baseline::reconcile(
            &conn,
            "space",
            "source",
            &StatsShardPayload::Totals(merged),
        )
        .unwrap();
        assert_eq!(revisions(), (2, 2));
    }

    #[tokio::test]
    async fn history_catchup_respects_cooldown_and_resumes_from_committed_page() {
        let server = MockV2Server::new();
        let source = TestClient::new("source");
        let peer = TestClient::new("peer");
        let mut recovery = None;
        for client in [&source, &peer] {
            server.issue_code(&client.device_id);
            let paired = pair_space(
                |f| client.with_db(f),
                &client.creds,
                &server,
                "http://mock",
                &client.device_id,
                &client.device_id,
                &client.device_id,
                recovery.as_deref(),
                true,
                false,
            )
            .await
            .unwrap();
            recovery = Some(paired.recovery_key);
        }
        let timestamp = Utc::now().to_rfc3339();
        for i in 0..=voicex_sync_protocol::MAX_PULL_LIMIT {
            source.dictate(&format!("r{i}"), "text", &timestamp, &timestamp[..10]);
        }
        sync_once(|f| source.with_db(f), &source.creds, &server, 0)
            .await
            .unwrap();
        server.state.lock().unwrap().limit_next_history_continuation = true;
        let sync = || sync_once(|f| peer.with_db(f), &peer.creds, &server, 0);
        assert!(matches!(
            sync().await,
            Err(SyncEngineError::Transport(
                TransportError::RateLimited { .. }
            ))
        ));
        {
            let db = peer.conn.lock().unwrap();
            let space = active_space_in(&db).unwrap().unwrap();
            assert_eq!(space.status, "waiting");
            assert!(space.last_error.is_none() && space.history_cursor > 0);
            let count: i64 = db
                .query_row("SELECT count(*) FROM history_record", [], |r| r.get(0))
                .unwrap();
            assert_eq!(count, voicex_sync_protocol::MAX_PULL_LIMIT as i64);
        }
        // The mock now permits the request. Manual and background cycles share this persisted gate.
        assert!(matches!(
            sync().await,
            Err(SyncEngineError::Transport(
                TransportError::RateLimited { .. }
            ))
        ));
        peer.conn
            .lock()
            .unwrap()
            .execute("UPDATE sync_spaces SET retry_at_ms=0", [])
            .unwrap();
        let resumed = sync().await.unwrap();
        assert_eq!(resumed.history_pulled, 1);
        let db = peer.conn.lock().unwrap();
        let space = active_space_in(&db).unwrap().unwrap();
        assert_eq!(space.status, "live");
        assert!(space.retry_at_ms.is_none());
    }

    #[tokio::test]
    async fn e2e_two_devices_stats_only_vs_history_edits_conflicts_delete_and_revocation() {
        let srv = MockV2Server::new();
        let mac = TestClient::new("mac-1");
        let win = TestClient::new("win-1");
        let stats_dev = TestClient::new("win-stats-only");

        // 1. Pair Mac (generates new recovery key) + Win (joins with same recovery key) + StatsOnly
        srv.issue_code("CODE-MAC");
        let mac_pair = pair_space(
            |f| mac.with_db(f),
            &mac.creds,
            &srv,
            "http://mock",
            "CODE-MAC",
            "mac-1",
            "MBP",
            None,
            true,
            true,
        )
        .await
        .unwrap();
        assert!(mac_pair.generated_new_recovery_key);

        // Wrong recovery key is rejected before pairing succeeds
        srv.issue_code("CODE-BAD");
        let bad_rk = MasterKey::generate().to_recovery_key();
        assert!(pair_space(
            |f| win.with_db(f),
            &win.creds,
            &srv,
            "http://mock",
            "CODE-BAD",
            "win-1",
            "Yoga",
            Some(&bad_rk),
            true,
            true,
        )
        .await
        .is_err());

        srv.issue_code("CODE-WIN");
        pair_space(
            |f| win.with_db(f),
            &win.creds,
            &srv,
            "http://mock",
            "CODE-WIN",
            "win-1",
            "Yoga",
            Some(&mac_pair.recovery_key),
            true,
            true,
        )
        .await
        .unwrap();

        srv.issue_code("CODE-STATS");
        pair_space(
            |f| stats_dev.with_db(f),
            &stats_dev.creds,
            &srv,
            "http://mock",
            "CODE-STATS",
            "win-stats-only",
            "WorkPC",
            Some(&mac_pair.recovery_key),
            false,
            false,
        )
        .await
        .unwrap();

        // 2. Mac creates a dictation; stats_dev creates a private dictation
        let now_ts = Utc::now().to_rfc3339();
        let today = Utc::now().format("%Y-%m-%d").to_string();
        mac.dictate("r-shared", "hello world", &now_ts, &today);
        stats_dev.dictate("r-private", "secret work note", &now_ts, &today);

        sync_once(|f| mac.with_db(f), &mac.creds, &srv, 0).await.unwrap();
        sync_once(|f| stats_dev.with_db(f), &stats_dev.creds, &srv, 0).await.unwrap();
        sync_once(|f| win.with_db(f), &win.creds, &srv, 0).await.unwrap();
        sync_once(|f| mac.with_db(f), &mac.creds, &srv, 0).await.unwrap();

        // Verify stats converged across all 3 devices (2 total dictations), while
        // stats_dev never pulled r-shared and never pushed r-private!
        {
            let sg = stats_dev.conn.lock().unwrap();
            let hist_cnt: i64 = sg
                .query_row("SELECT COUNT(*) FROM history_record", [], |r| r.get(0))
                .unwrap();
            assert_eq!(hist_cnt, 1); // Only its own r-private
            let all = crate::sync_v2::store::get_overview_usage_stats_in(
                &sg,
                "win-stats-only",
                crate::sync_v2::store::OverviewScope::All,
            )
            .unwrap();
            assert_eq!(all.total_recording_count, 2);
        }
        {
            let wg = win.conn.lock().unwrap();
            let private_leaked: i64 = wg
                .query_row(
                    "SELECT COUNT(*) FROM history_record WHERE id = 'r-private'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(private_leaked, 0);
        }

        // 3. Concurrent offline manual edits on r-shared from Mac & Win -> both converge with recoverable alternative
        {
            let mg = mac.conn.lock().unwrap();
            on_local_edit_applied_tx(
                &mg,
                "r-shared",
                "ed-mac",
                EditKind::Manual,
                Some("mac version"),
                &now_ts,
                None,
            )
            .unwrap();
        }
        {
            let wg = win.conn.lock().unwrap();
            on_local_edit_applied_tx(
                &wg,
                "r-shared",
                "ed-win",
                EditKind::Manual,
                Some("win version"),
                &now_ts,
                None,
            )
            .unwrap();
        }
        sync_once(|f| mac.with_db(f), &mac.creds, &srv, 0).await.unwrap();
        sync_once(|f| win.with_db(f), &win.creds, &srv, 0).await.unwrap();
        sync_once(|f| mac.with_db(f), &mac.creds, &srv, 0).await.unwrap();

        let (mac_disp, win_disp) = {
            let mg = mac.conn.lock().unwrap();
            let wg = win.conn.lock().unwrap();
            let m_text: Option<String> = mg
                .query_row("SELECT edited_text FROM history_record WHERE id = 'r-shared'", [], |r| r.get(0))
                .unwrap();
            let w_text: Option<String> = wg
                .query_row("SELECT edited_text FROM history_record WHERE id = 'r-shared'", [], |r| r.get(0))
                .unwrap();
            assert_eq!(list_edit_conflict_alternatives_in(&mg, "r-shared").unwrap().len(), 1);
            assert_eq!(list_edit_conflict_alternatives_in(&wg, "r-shared").unwrap().len(), 1);
            (m_text, w_text)
        };
        assert_eq!(mac_disp, win_disp);

        // Resolve conflict on Mac -> Win converges with 0 conflicts
        {
            let mg = mac.conn.lock().unwrap();
            resolve_edit_conflict_in(&mg, "r-shared", Some("mac version")).unwrap();
        }
        sync_once(|f| mac.with_db(f), &mac.creds, &srv, 0).await.unwrap();
        sync_once(|f| win.with_db(f), &win.creds, &srv, 0).await.unwrap();
        {
            let wg = win.conn.lock().unwrap();
            assert!(list_edit_conflict_alternatives_in(&wg, "r-shared").unwrap().is_empty());
            let w_text: Option<String> = wg
                .query_row("SELECT edited_text FROM history_record WHERE id = 'r-shared'", [], |r| r.get(0))
                .unwrap();
            assert_eq!(w_text.as_deref(), Some("mac version"));
        }

        // 4. User deletes r-shared on Mac -> removed on Win while dictation totals stay 2
        {
            let mg = mac.conn.lock().unwrap();
            let tx = mg.unchecked_transaction().unwrap();
            on_local_history_deleted_tx(&tx, "r-shared", true).unwrap();
            tx.execute("DELETE FROM history_record WHERE id = 'r-shared'", []).unwrap();
            tx.commit().unwrap();
        }
        sync_once(|f| mac.with_db(f), &mac.creds, &srv, 0).await.unwrap();
        sync_once(|f| win.with_db(f), &win.creds, &srv, 0).await.unwrap();
        {
            let wg = win.conn.lock().unwrap();
            let cnt: i64 = wg
                .query_row("SELECT COUNT(*) FROM history_record WHERE id = 'r-shared'", [], |r| r.get(0))
                .unwrap();
            assert_eq!(cnt, 0);
            let all = crate::sync_v2::store::get_overview_usage_stats_in(
                &wg,
                "win-1",
                crate::sync_v2::store::OverviewScope::All,
            )
            .unwrap();
            assert_eq!(all.total_recording_count, 2);
        }

        // 5. Revoke Win -> Win gets DeviceRevoked & status='revoked', while Mac keeps syncing cleanly!
        srv.revoke("win-1");
        let win_err = sync_once(|f| win.with_db(f), &win.creds, &srv, 0).await;
        assert!(matches!(
            win_err,
            Err(SyncEngineError::Transport(TransportError::DeviceRevoked(_)))
        ));
        assert!(sync_once(|f| mac.with_db(f), &mac.creds, &srv, 0).await.is_ok());

        // 6. Verify widening stats_dev from stats-only to history pulls existing history/tombstones cleanly
        {
            let sg = stats_dev.conn.lock().unwrap();
            update_sync_scope_tx(&sg, &mac_pair.space_id, true, false).unwrap();
        }
        let widened = sync_once(|f| stats_dev.with_db(f), &stats_dev.creds, &srv, 0)
            .await
            .unwrap();
        assert!(widened.history_pulled >= 1);
    }

    #[tokio::test]
    async fn s6_s9_offline_scope_sync_large_stats_batching_and_oversized_isolation() {
        let srv = MockV2Server::new();
        srv.issue_code("VXP2-S6-A");
        srv.issue_code("VXP2-S6-B");
        let dev_a = TestClient::new("dev-a");
        let dev_b = TestClient::new("dev-b");

        let pair_a = pair_space(
            |f| dev_a.with_db(f),
            &dev_a.creds,
            &srv,
            "http://mock",
            "VXP2-S6-A",
            "dev-a",
            "MacA",
            None,
            false,
            false,
        )
        .await
        .unwrap();
        let _pair_b = pair_space(
            |f| dev_b.with_db(f),
            &dev_b.creds,
            &srv,
            "http://mock",
            "VXP2-S6-B",
            "dev-b",
            "WinB",
            Some(&pair_a.recovery_key),
            true,
            true,
        )
        .await
        .unwrap();

        // S6: Dev A widens scope offline (`scope_version` > `acked_scope_version`).
        // Before sync_once, status snapshot reports `scope_sync_pending == true`.
        {
            let g = dev_a.conn.lock().unwrap();
            update_sync_scope_tx(&g, &pair_a.space_id, true, true).unwrap();
            let snap = get_status_snapshot_in(&g, &dev_a.creds, "dev-a").unwrap();
            assert!(snap.scope_sync_pending);
        }
        // S9a: Seed 105 dirty monthly stats shards (> MAX_PUSH_BATCH_LEN=100) on dev A
        {
            let g = dev_a.conn.lock().unwrap();
            for i in 0..105 {
                let year = 2015 + (i / 12);
                let month = (i % 12) + 1;
                let sk = format!("daily:{year:04}-{month:02}");
                bump_local_stats_shard_tx(&g, &pair_a.space_id, "dev-a", &sk).unwrap();
            }
        }
        // First sync_once pushes updated scope (S6) + batches all 106 stats shards cleanly!
        let sum = sync_once(|f| dev_a.with_db(f), &dev_a.creds, &srv, 0)
            .await
            .unwrap();
        assert_eq!(sum.stats_pushed, 106); // 105 monthly + 1 totals
        {
            let g = dev_a.conn.lock().unwrap();
            let snap = get_status_snapshot_in(&g, &dev_a.creds, "dev-a").unwrap();
            assert!(!snap.scope_sync_pending);
            assert_eq!(snap.pending_stats_count, 0);
        }

        // S9b: Dev A has 1 oversized (>2 MiB) history record + 1 normal history record,
        // while Dev B already pushed a record. Dev A's oversized record must be isolated
        // (flagged `oversized:...`) while its normal record pushes AND Dev B's record still pulls!
        dev_b.dictate("from-b", "hello from b", "2026-11-24T12:00:00Z", "2026-11-24");
        sync_once(|f| dev_b.with_db(f), &dev_b.creds, &srv, 0)
            .await
            .unwrap();

        let huge_text = "x".repeat(MAX_PUSH_BODY_BYTES);
        dev_a.dictate("a-huge", &huge_text, "2026-11-24T12:01:00Z", "2026-11-24");
        dev_a.dictate("a-small", "normal short text", "2026-11-24T12:02:00Z", "2026-11-24");

        let res = sync_once(|f| dev_a.with_db(f), &dev_a.creds, &srv, 0).await;
        // Surfaces visible error for the oversized record...
        assert!(res.is_err());
        // ...while STILL pushing `a-small` and pulling `from-b`!
        sync_once(|f| dev_b.with_db(f), &dev_b.creds, &srv, 0)
            .await
            .unwrap();
        {
            let ga = dev_a.conn.lock().unwrap();
            let pulled_from_b: i64 = ga
                .query_row("SELECT COUNT(*) FROM history_record WHERE id = 'from-b'", [], |r| r.get(0))
                .unwrap();
            assert_eq!(pulled_from_b, 1);
            let oversized_err: String = ga
                .query_row(
                    "SELECT last_error FROM sync_outbox_ops WHERE record_id = 'a-huge'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(oversized_err.starts_with(OVERSIZED_ERROR_PREFIX));
        }
        {
            let gb = dev_b.conn.lock().unwrap();
            let got_small: i64 = gb
                .query_row("SELECT COUNT(*) FROM history_record WHERE id = 'a-small'", [], |r| r.get(0))
                .unwrap();
            assert_eq!(got_small, 1);
        }
    }

    #[test]
    fn s4_startup_reconciliation_binds_existing_and_neutralizes_full_dir_clone() {
        let dir = tempfile::TempDir::new().unwrap();
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE user_config (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE history_record (id TEXT PRIMARY KEY, timestamp TEXT NOT NULL, text TEXT NOT NULL, mode TEXT NOT NULL, duration_ms INTEGER NOT NULL);
             CREATE TABLE device_usage_stats (device_id TEXT PRIMARY KEY);",
        )
        .unwrap();
        crate::sync_v2::store::init_schema(&conn).unwrap();
        conn.execute(
            "INSERT INTO user_config (key, value) VALUES ('sync_device_id', 'dev-orig')",
            [],
        )
        .unwrap();
        upsert_sync_space_tx(
            &conn,
            "selfhost:srv1:acc1",
            "selfhost",
            "http://127.0.0.1:8787",
            "srv1",
            "acc1",
            "dev-orig",
            true,
            true,
            Some("tag"),
            true,
        )
        .unwrap();
        let creds = CredentialStore::in_data_dir(dir.path());
        creds
            .save(
                "selfhost:srv1:acc1",
                &SpaceCredentials {
                    device_token: "vxd2_orig_token".into(),
                    recovery_key: "VXK2-TEST".into(),
                },
            )
            .unwrap();

        // First boot on original machine A: binds `device-identity.json` without disabling sync
        let r1 = reconcile_startup_device_identity_in(&conn, dir.path(), "fp-machine-a").unwrap();
        assert_eq!(r1.device_id, "dev-orig");
        assert!(!r1.rotated_for_new_install);
        assert!(!r1.existed_on_disk);
        assert!(active_space_in(&conn).unwrap().is_some());
        assert!(creds.get("selfhost:srv1:acc1").unwrap().is_some());

        // The normal startup path must also distinguish a DB-only copy.
        let db_only = tempfile::tempdir().unwrap();
        let mut copied = Connection::open_in_memory().unwrap();
        rusqlite::backup::Backup::new(&conn, &mut copied)
            .unwrap()
            .run_to_completion(128, Duration::ZERO, None)
            .unwrap();
        let clone_id =
            reconcile_startup_device_identity_in(&copied, db_only.path(), "fp-machine-c").unwrap();
        assert_ne!(clone_id.device_id, r1.device_id);
        assert!(active_space_in(&copied).unwrap().is_none());
        let again =
            reconcile_startup_device_identity_in(&copied, db_only.path(), "fp-machine-c").unwrap();
        assert_eq!(again.device_id, clone_id.device_id);

        // Second boot on same machine A: `existed_on_disk == true`, stays active
        let r2 = reconcile_startup_device_identity_in(&conn, dir.path(), "fp-machine-a").unwrap();
        assert_eq!(r2.device_id, "dev-orig");
        assert!(!r2.rotated_for_new_install);
        assert!(r2.existed_on_disk);

        // Simulated full directory copy to machine B (different fingerprint):
        // must mint fresh device_id, update user_config, disable cloned space, and purge cloned creds!
        let r3 = reconcile_startup_device_identity_in(&conn, dir.path(), "fp-machine-b").unwrap();
        assert_ne!(r3.device_id, "dev-orig");
        assert!(r3.rotated_for_new_install);
        assert!(active_space_in(&conn).unwrap().is_none());
        let status: String = conn
            .query_row(
                "SELECT status FROM sync_spaces WHERE space_id = 'selfhost:srv1:acc1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(status, "disabled");
        let persisted_id: String = conn
            .query_row(
                "SELECT value FROM user_config WHERE key = 'sync_device_id'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(persisted_id, r3.device_id);
        assert_eq!(creds.get("selfhost:srv1:acc1").unwrap(), None);
    }
}
