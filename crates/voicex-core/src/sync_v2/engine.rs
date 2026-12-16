//! Public client API. No background service is started by opening a database.
pub use super::cycle::*;
pub use super::device::{
    SyncV2StatusSnapshot, get_status_snapshot_in, reconcile_startup_device_identity_in,
};
use super::{credentials::CredentialStore, transport::SyncTransport};
use crate::storage::StorageError;
use rusqlite::Connection;

pub(crate) static KNOWLEDGE_GENERATION: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

pub(super) fn knowledge_projected() {
    KNOWLEDGE_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Release);
}

pub fn knowledge_generation() -> u64 {
    KNOWLEDGE_GENERATION.load(std::sync::atomic::Ordering::Acquire)
}

/// Run one complete push + pull synchronization cycle for the active sync space.
pub async fn sync_once<F, T>(
    with_conn: F,
    creds: &CredentialStore,
    transport: &T,
    text_retention_days: u32,
    recordings: &std::path::Path,
) -> Result<SyncCycleSummary, SyncEngineError>
where
    F: Fn(&dyn Fn(&Connection) -> Result<(), StorageError>) -> Result<(), StorageError>,
    T: SyncTransport,
{
    sync_once_with_cleanup(with_conn, creds, transport, text_retention_days, |conn| {
        super::store::flush_pending_audio_deletes_in(conn, recordings)
    })
    .await
}

#[cfg(test)]
mod tests;
