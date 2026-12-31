//! Offline rollback for the connection-registry upgrade. Never opens the
//! application or runs a migration. A dry run is the default.
use rusqlite::{Connection, OpenFlags, backup::Backup};
use std::{
    error::Error,
    path::{Path, PathBuf},
    time::Duration,
};
use voicex_core::storage::{CURRENT_SCHEMA_VERSION, upgrade_snapshot};
type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn copy(source: &Connection, destination: &mut Connection) -> Result<()> {
    Backup::new(source, destination)?.run_to_completion(256, Duration::from_millis(10), None)?;
    let check: String = destination.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    if check != "ok" {
        return Err("Database integrity check failed".into());
    }
    Ok(())
}
fn open_snapshot(path: &Path) -> Result<Connection> {
    let old = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let version: i32 = old.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if !(0..CURRENT_SCHEMA_VERSION).contains(&version) || !old.table_exists(None, "user_config")? {
        return Err("Not a VoiceX pre-upgrade snapshot".into());
    }
    let check: String = old.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    if check != "ok" {
        return Err("Snapshot integrity check failed".into());
    }
    Ok(old)
}
fn restore(path: &Path, snapshot: &Path) -> Result<PathBuf> {
    let old = open_snapshot(snapshot)?;
    let mut live = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let version: i32 = live.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if !(2..=CURRENT_SCHEMA_VERSION).contains(&version)
        || version <= old.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?
        || !live.table_exists(None, "user_config")?
    {
        return Err("Expected a VoiceX database newer than the snapshot".into());
    }
    live.execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE; COMMIT;")?;
    let file = tempfile::Builder::new()
        .prefix("voicex-before-rollback-")
        .suffix(".db")
        .tempfile_in(path.parent().unwrap())?;
    let mut archive = Connection::open(file.path())?;
    copy(&live, &mut archive)?;
    drop(archive);
    let (_, saved) = file.keep()?;
    eprintln!("Preserved current private database at {}", saved.display());
    copy(&old, &mut live)?;
    Ok(saved)
}
fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let path = PathBuf::from(args.next().ok_or(
        "Usage: voicex-settings PATH_TO_VOICEX_DB [--pre-bailian] [--restore | --delete-snapshot]",
    )?)
    .canonicalize()?;
    let mut args = args.peekable();
    let snapshot = if args.peek().is_some_and(|arg| arg == "--pre-bailian") {
        args.next();
        path.with_extension("pre-bailian.sqlite3")
    } else {
        upgrade_snapshot(&path)
    };
    let modified: chrono::DateTime<chrono::Local> = snapshot.metadata()?.modified()?.into();
    eprintln!(
        "Snapshot {} ({modified}) contains history and old keys. Close VoiceX first. Restoring reverts all records and settings to this point.",
        snapshot.display()
    );
    let option = args.next();
    if args.next().is_some() {
        return Err("Unexpected arguments".into());
    }
    match option.as_deref().and_then(|s| s.to_str()) {
        None => {
            open_snapshot(&snapshot)?;
        }
        Some("--restore") => {
            restore(&path, &snapshot)?;
        }
        Some("--delete-snapshot") => std::fs::remove_file(snapshot)?,
        _ => return Err("Unknown option".into()),
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rollback_preserves_both_versions() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("voicex.db");
        let c = Connection::open(&path)?;
        c.execute_batch("PRAGMA user_version=1;CREATE TABLE user_config(key TEXT PRIMARY KEY,value TEXT);INSERT INTO user_config VALUES('app_settings','{}');")?;
        drop(c);
        drop(voicex_core::storage::open_connection(&path, |_| Ok(()))?);
        let saved = restore(&path, &upgrade_snapshot(&path))?;
        assert_eq!(
            open_snapshot(&path)?.query_row("SELECT value FROM user_config", [], |r| r
                .get::<_, String>(0))?,
            "{}"
        );
        assert_eq!(
            Connection::open(saved)?
                .query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?,
            CURRENT_SCHEMA_VERSION
        );
        Ok(())
    }
}
