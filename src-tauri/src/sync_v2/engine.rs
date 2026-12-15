//! Tauri background service and host-specific hooks for the shared Sync V2 engine.
use super::background::Schedule;
use super::credentials::{current_machine_fingerprint, CredentialStore};
use super::self_host_transport;
use super::store::active_space_in;
use super::transport::{SyncTransport, TransportError};
use crate::storage::{self, StorageError};
use rusqlite::Connection;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
pub use voicex_core::sync_v2::engine::*;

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
    sync_once_with_cleanup(
        |operation| {
            with_conn(&|conn| {
                let generation = knowledge_generation();
                let result = operation(conn);
                // Invalidate while the database lock still protects the new settings.
                if generation != knowledge_generation() {
                    storage::invalidate_settings_cache();
                }
                result
            })
        },
        creds,
        transport,
        text_retention_days,
        storage::flush_pending_audio_deletes_in,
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
    wake: Option<Arc<Notify>>,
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
        let wake = Arc::new(Notify::new());
        inner.cancel = Some(cancel.clone());
        inner.wake = Some(wake.clone());
        drop(inner);

        tauri::async_runtime::spawn(run_background_loop(
            app,
            data_dir,
            cancel,
            wake,
            Arc::clone(&self.sync_lock),
        ));
    }

    pub fn stop(&self) {
        let mut inner = self.inner.lock().expect("sync_v2 lock");
        if let Some(cancel) = inner.cancel.take() {
            cancel.cancel();
        }
        inner.wake = None;
    }

    pub fn notify_local_change(&self) {
        let inner = self.inner.lock().expect("sync_v2 lock");
        if let Some(wake) = inner.wake.as_ref() {
            wake.notify_one();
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
    if let Ok(snapshot) = storage::with_db(|conn| get_status_snapshot_in(conn, &creds, &device_id))
    {
        let _ = app.emit("sync_v2:state", snapshot);
    }
}

async fn run_background_loop(
    app: AppHandle,
    data_dir: PathBuf,
    cancel: CancellationToken,
    wake: Arc<Notify>,
    sync_lock: Arc<tokio::sync::Mutex<()>>,
) {
    let creds = CredentialStore::in_data_dir(&data_dir);

    let Some(initial) = storage::with_db(active_space_in).ok().flatten() else {
        return;
    };
    let Ok(transport) = self_host_transport(&initial.server_url) else {
        return;
    };
    let mut schedule = None;
    loop {
        if let Some(timer) = &schedule {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = Schedule::wait(timer) => {}
            }
        }
        let _guard = sync_lock.lock().await;
        if cancel.is_cancelled() {
            break;
        }
        let Some(space) = storage::with_db(active_space_in).ok().flatten() else {
            break;
        };
        if !space.scope_config().enabled || space.space_id != initial.space_id {
            break;
        }
        if schedule.is_none() {
            if let Ok(Some(c)) = creds.get(&space.space_id) {
                schedule = Some(Schedule::start(
                    transport.clone(),
                    c.device_token,
                    wake.clone(),
                ));
            }
        }
        let retention_days = storage::get_settings_cached()
            .map(|s| s.text_retention_days)
            .unwrap_or(0);
        let generation = knowledge_generation();
        let res = sync_once(|f| storage::with_db(f), &creds, &transport, retention_days).await;
        if generation != knowledge_generation() {
            crate::commands::settings::knowledge_changed(&app);
        }
        emit_v2_status(&app, &data_dir);
        if let Some(timer) = &mut schedule {
            timer.finished(&res);
        }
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
            Err(SyncEngineError::Transport(TransportError::RateLimited { .. })) => {
                let _ = app.emit(
                    "history:updated",
                    serde_json::json!({ "source": "sync_v2" }),
                );
            }
            Err(SyncEngineError::Transport(TransportError::DeviceRevoked(_))) => break,
            Err(_) => {}
        }
        drop(_guard);
        if schedule.is_none() {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = tokio::time::sleep(std::time::Duration::from_secs(10)) => {}
            }
        }
    }
}
