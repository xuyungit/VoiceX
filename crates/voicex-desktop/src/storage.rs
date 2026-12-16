//! Background observers operate on the connection supplied by this host.
//! Never resolve a default database path here.
use rusqlite::Connection;
use std::sync::{Mutex, OnceLock};
pub use voicex_core::storage::{
    StorageError, UNTRACKED_APP_KEY, read_settings_for_update as read_settings_from_connection,
    recent_apps::get_recent_target_apps_in,
};
use voicex_core::storage::{get_user_config_value_in, set_user_config_value_in};
static DB: OnceLock<Mutex<Connection>> = OnceLock::new();
pub fn attach(conn: Connection) -> Result<(), StorageError> {
    DB.set(Mutex::new(conn))
        .map_err(|_| StorageError::ConnectionFailed("Desktop database already attached".into()))
}
pub fn with_db<T, F>(f: F) -> Result<T, StorageError>
where
    F: FnOnce(&Connection) -> Result<T, StorageError>,
{
    let db = DB.get().ok_or(StorageError::NotInitialized)?;
    // A panic while the lock was held unwinds through any open transaction,
    // which rolls it back, so the connection is still consistent. Refusing it
    // would instead fail every later save until the app restarts.
    let conn = db.lock().unwrap_or_else(|poisoned| {
        log::warn!("Database lock was poisoned by a panic; recovering");
        db.clear_poison();
        poisoned.into_inner()
    });
    f(&conn)
}

pub fn get_output_mute_recovery() -> Result<Option<String>, StorageError> {
    with_db(|conn| get_user_config_value_in(conn, "output_mute_recovery"))
}

pub(crate) fn save_output_mute_recovery(json: &str) -> Result<(), StorageError> {
    with_db(|conn| set_user_config_value_in(conn, "output_mute_recovery", json))
}
