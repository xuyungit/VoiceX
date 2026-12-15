//! Tauri lifecycle and notifications for the shared observer.
use crate::post_edit::records::cleanup;
use crate::storage::{self, StorageError};
use voicex_core::storage::edits::ObservedEditScope;
pub(crate) const OBSERVED_EDIT_SCOPE: ObservedEditScope = ObservedEditScope::FollowSyncSettings;
use std::sync::OnceLock;
use tauri::Emitter;
static APP: OnceLock<tauri::AppHandle> = OnceLock::new();
pub fn init(app: &tauri::AppHandle) -> Result<(), StorageError> {
    let _ = APP.set(app.clone());
    crate::post_edit::records::init(crate::post_edit::records::ObserverHost {
        scope: OBSERVED_EDIT_SCOPE,
        changed,
        history_changed,
    })?;
    // Tombstone expiration is housekeeping and does not need to block startup.
    tauri::async_runtime::spawn(async {
        tokio::time::sleep(std::time::Duration::from_secs(10)).await;
        let _ = tauri::async_runtime::spawn_blocking(|| {
            if let Err(err) = storage::with_db(cleanup) {
                log::warn!("Deferred post-edit tombstone cleanup failed: {err}");
            }
        })
        .await;
    });
    Ok(())
}

pub(crate) fn history_changed(id: &str) {
    if let Some(app) = APP.get() {
        use tauri::Manager;
        if let Some(sync_v2) = app.try_state::<crate::sync_v2::engine::SyncV2Service>() {
            sync_v2.notify_local_change();
        }
        if let Err(error) = app.emit("history:updated", serde_json::json!({ "id": id })) {
            log::warn!("Could not notify dictation history: {error}");
        }
    }
}
pub fn changed() {
    if let Some(app) = APP.get() {
        if let Err(error) = app.emit("post-edit:updated", ()) {
            log::warn!("Could not notify post-edit history: {error}");
        }
    }
}
