//! Tauri owns the process-wide history readers. Lab owns one instance per database.
use super::{HistoryRecord, HistoryRecordType, StorageError};
use std::{path::Path, sync::OnceLock};

use voicex_core::storage::history_search::SearchReaders;

static READERS: OnceLock<SearchReaders> = OnceLock::new();

pub(super) fn init(path: &Path) -> Result<(), StorageError> {
    let readers = SearchReaders::open(path)?;
    let _ = READERS.set(readers);
    Ok(())
}

fn readers() -> Result<&'static SearchReaders, String> {
    READERS
        .get()
        .ok_or_else(|| StorageError::NotInitialized.to_string())
}

/// Called on the main IPC path before submitting any SQL for a new search.
pub fn begin() -> Result<u64, String> {
    Ok(readers()?.begin())
}

pub async fn page(
    id: u64,
    limit: u32,
    offset: u32,
    query: String,
    kind: HistoryRecordType,
    target_app_key: Option<String>,
) -> Result<Vec<HistoryRecord>, String> {
    readers()?
        .page(id, limit, offset, query, kind, target_app_key)
        .await
}

pub async fn count(
    id: u64,
    query: String,
    kind: HistoryRecordType,
    target_app_key: Option<String>,
) -> Result<u32, String> {
    readers()?.count(id, query, kind, target_app_key).await
}
