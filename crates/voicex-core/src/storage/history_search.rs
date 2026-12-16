//! Cancellable history reads, isolated from the connection used by dictation.
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use rusqlite::{Connection, OpenFlags};
use tokio::sync::Mutex;

use super::{count_history_in, search_history_in};
use super::{HistoryRecord, HistoryRecordType, StorageError};

const SUPERSEDED: &str = "History search superseded";

#[derive(Clone)]
pub struct SearchReaders {
    // A full count must not delay a page, including a later scroll page.
    pages: Arc<Mutex<Connection>>,
    counts: Arc<Mutex<Connection>>,
    generation: Arc<AtomicU64>,
}

impl SearchReaders {
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        let open = || {
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map(|conn| Arc::new(Mutex::new(conn)))
                .map_err(|e| StorageError::ConnectionFailed(e.to_string()))
        };
        Ok(Self {
            pages: open()?,
            counts: open()?,
            generation: Arc::new(AtomicU64::new(0)),
        })
    }

    pub fn begin(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn is_current(&self, id: u64) -> bool {
        id == self.generation.load(Ordering::SeqCst)
    }

    async fn read<T: Send + 'static>(
        &self,
        reader: Arc<Mutex<Connection>>,
        id: u64,
        query: impl FnOnce(&Connection) -> Result<T, StorageError> + Send + 'static,
    ) -> Result<T, String> {
        if !self.is_current(id) {
            return Err(SUPERSEDED.into());
        }
        // Waiting requests do not occupy blocking-pool or async-runtime threads.
        // Superseded requests are discarded before executing any SQL.
        let mut conn = reader.lock_owned().await;
        if !self.is_current(id) {
            return Err(SUPERSEDED.into());
        }
        let generation = self.generation.clone();
        tokio::task::spawn_blocking(move || run_query(&mut conn, generation, id, query))
            .await
            .map_err(|e| e.to_string())?
    }
}

fn run_query<T>(
    conn: &mut Connection,
    generation: Arc<AtomicU64>,
    id: u64,
    query: impl FnOnce(&Connection) -> Result<T, StorageError>,
) -> Result<T, String> {
    if generation.load(Ordering::SeqCst) != id {
        return Err(SUPERSEDED.into());
    }
    let current = generation.clone();
    // SQLite checks this while scanning, so an old LIKE/COUNT really stops.
    // No interrupt is ever sent to the recording/settings connection.
    conn.progress_handler(1000, Some(move || current.load(Ordering::SeqCst) != id))
        .map_err(|err| err.to_string())?;
    let result = query(conn);
    conn.progress_handler(0, None::<fn() -> bool>)
        .map_err(|err| err.to_string())?;
    if generation.load(Ordering::SeqCst) != id {
        return Err(SUPERSEDED.into());
    }
    result.map_err(|e| e.to_string())
}

impl SearchReaders {
    pub async fn page(
        &self,
        id: u64,
        limit: u32,
        offset: u32,
        query: String,
        kind: HistoryRecordType,
        target_app_key: Option<String>,
    ) -> Result<Vec<HistoryRecord>, String> {
        self.read(self.pages.clone(), id, move |conn| {
            search_history_in(conn, limit, offset, &query, kind, target_app_key.as_deref())
        })
        .await
    }

    pub async fn count(
        &self,
        id: u64,
        query: String,
        kind: HistoryRecordType,
        target_app_key: Option<String>,
    ) -> Result<u32, String> {
        self.read(self.counts.clone(), id, move |conn| {
            count_history_in(conn, &query, kind, target_app_key.as_deref())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    fn fixture() -> (tempfile::TempDir, Connection, Arc<SearchReaders>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        let writer = Connection::open(&path).unwrap();
        writer
            .execute_batch(
                "PRAGMA journal_mode=WAL; CREATE TABLE entries(value INTEGER);
             INSERT INTO entries VALUES (1);",
            )
            .unwrap();
        writer.busy_timeout(Duration::ZERO).unwrap();
        let readers = Arc::new(SearchReaders::open(&path).unwrap());
        (dir, writer, readers)
    }

    fn value(conn: &Connection) -> Result<i64, StorageError> {
        conn.query_row("SELECT value FROM entries", [], |row| row.get(0))
            .map_err(|e| StorageError::QueryFailed(e.to_string()))
    }

    #[test]
    fn count_snapshot_does_not_block_writes_or_pages() {
        let (_dir, writer, readers) = fixture();
        let count = readers.counts.try_lock().unwrap();
        count.execute_batch("BEGIN").unwrap();
        assert_eq!(value(&count).unwrap(), 1);

        // A writer with zero busy timeout must commit while the count snapshot is open.
        writer.execute("UPDATE entries SET value=2", []).unwrap();
        let page = readers.pages.try_lock().unwrap();
        assert_eq!(value(&page).unwrap(), 2);
        assert_eq!(value(&count).unwrap(), 1);
        count.execute_batch("COMMIT").unwrap();
        assert_eq!(value(&count).unwrap(), 2);
        let error = page.execute("UPDATE entries SET value=3", []).unwrap_err();
        assert_eq!(
            error.sqlite_error_code(),
            Some(rusqlite::ErrorCode::ReadOnly)
        );
    }

    #[tokio::test]
    async fn superseded_queued_reads_never_execute_sql() {
        let (_dir, _writer, readers) = fixture();
        let held = readers.pages.lock().await;
        let executed = Arc::new(AtomicUsize::new(0));
        let mut waiting = Vec::new();
        for _ in 0..3 {
            let id = readers.begin();
            let reader = readers.clone();
            let executed = executed.clone();
            waiting.push(tokio::spawn(async move {
                reader
                    .read(reader.pages.clone(), id, move |conn| {
                        executed.fetch_add(1, Ordering::SeqCst);
                        value(conn)
                    })
                    .await
            }));
            tokio::task::yield_now().await;
        }
        drop(held);
        let latest = waiting.pop().unwrap();
        for old in waiting {
            assert_eq!(old.await.unwrap().unwrap_err(), SUPERSEDED);
        }
        assert_eq!(latest.await.unwrap().unwrap(), 1);
        assert_eq!(executed.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn changing_generation_interrupts_sql_and_connection_can_be_reused() {
        let mut conn = Connection::open_in_memory().unwrap();
        let generation = Arc::new(AtomicU64::new(1));
        let result = run_query(&mut conn, generation.clone(), 1, |conn| {
            // Supersede after the initial check. The SQLite progress callback
            // must interrupt a bounded scan, even without a competing thread.
            generation.store(2, Ordering::SeqCst);
            let error = conn
                .query_row(
                    "WITH RECURSIVE numbers(n) AS (VALUES(0) UNION ALL
                 SELECT n+1 FROM numbers WHERE n<1000)
                 SELECT sum(n) FROM numbers",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap_err();
            assert_eq!(
                error.sqlite_error_code(),
                Some(rusqlite::ErrorCode::OperationInterrupted)
            );
            Ok(())
        });
        assert_eq!(result.unwrap_err(), SUPERSEDED);
        let answer = run_query(&mut conn, generation, 2, |conn| {
            conn.query_row("SELECT 42", [], |row| row.get::<_, i64>(0))
                .map_err(|e| StorageError::QueryFailed(e.to_string()))
        });
        assert_eq!(answer.unwrap(), 42);
    }
}
