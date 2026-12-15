//! Stage file removal with the history change. Disk I/O happens after commit.
use super::StorageError;
use rusqlite::{Connection, OptionalExtension};

pub(crate) fn enqueue(
    conn: &Connection,
    id: &str,
    validate: impl FnOnce(&str) -> Result<(), StorageError>,
) -> Result<(), StorageError> {
    let path = conn
        .query_row(
            "SELECT audio_path FROM history_record WHERE id = ?1",
            [id],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();
    if let Some(path) = path.filter(|p| !p.trim().is_empty()) {
        validate(&path)?;
        if std::path::Path::new(&path).is_dir() {
            return Err(StorageError::InvalidInput("Expected an audio file".into()));
        }
        enqueue_path(conn, &path)?;
    }
    Ok(())
}

pub(crate) fn enqueue_path(conn: &Connection, path: &str) -> Result<(), StorageError> {
    conn.execute(
        "INSERT OR IGNORE INTO sync_pending_audio_deletes (path, created_at) VALUES (?1, ?2)",
        rusqlite::params![path, chrono::Utc::now().to_rfc3339()],
    )?;
    Ok(())
}

pub(crate) fn flush(
    conn: &Connection,
    validate: impl Fn(&str) -> Result<(), StorageError>,
) -> Result<usize, StorageError> {
    let paths = conn
        .prepare("SELECT path FROM sync_pending_audio_deletes ORDER BY created_at ASC")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let mut deleted = 0;
    for path in paths {
        let referenced: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM history_record WHERE audio_path=?1)",
            [&path],
            |r| r.get(0),
        )?;
        if !referenced {
            if let Err(err) = validate(&path) {
                log::warn!("Cannot validate pending recording, leaving it queued: {err}");
                continue;
            }
            match std::fs::remove_file(&path) {
                Ok(()) => deleted += 1,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => {
                    log::warn!("Deferred audio cleanup failed (will retry): {e}");
                    continue;
                }
            }
        }
        conn.execute(
            "DELETE FROM sync_pending_audio_deletes WHERE path = ?1",
            [&path],
        )?;
    }
    Ok(deleted)
}
