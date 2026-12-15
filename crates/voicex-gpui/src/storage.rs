//! The icon cache and observer share a connection to the validated Lab directory.
//! Neither needs the dictation worker to persist background updates.
use crate::{
    Bus, Event, app_icons,
    foreground_app::{self, RecentTargetApp},
};
use rusqlite::Connection;
use std::{
    path::Path,
    sync::{Mutex, OnceLock},
};
use voicex_core::storage::{Database, get_user_config_value_in, set_user_config_value_in};
pub(crate) use voicex_core::storage::{
    StorageError, UNTRACKED_APP_KEY, ensure_column,
    read_settings_for_update as read_settings_from_connection,
};

#[path = "../../../src-tauri/src/storage/recent_apps.rs"]
mod recent_apps;
pub(crate) use recent_apps::get_recent_target_apps_in;

static BACKGROUND_DB: OnceLock<Mutex<Database>> = OnceLock::new();

pub fn with_db<T>(
    f: impl FnOnce(&Connection) -> Result<T, StorageError>,
) -> Result<T, StorageError> {
    let db = BACKGROUND_DB
        .get()
        .ok_or(StorageError::NotInitialized)?
        .lock()
        .map_err(|e| StorageError::ConnectionFailed(e.to_string()))?;
    f(db.connection())
}

pub(crate) fn get_output_mute_recovery() -> Result<Option<String>, StorageError> {
    with_db(|conn| get_user_config_value_in(conn, "output_mute_recovery"))
}

pub(crate) fn save_output_mute_recovery(json: &str) -> Result<(), StorageError> {
    with_db(|conn| set_user_config_value_in(conn, "output_mute_recovery", json))
}

pub fn attach(dir: &Path, bus: &Bus) -> anyhow::Result<()> {
    let db = Database::open(dir)?;
    let recent = get_recent_target_apps_in(db.connection())?;
    BACKGROUND_DB
        .set(Mutex::new(db))
        .map_err(|_| anyhow::anyhow!("Lab database already attached"))?;
    app_icons::init(dir)?;
    let icons = dir.join("app_icons");
    let (tx, rx) = crossbeam_channel::unbounded();
    let notify = bus.clone();
    std::thread::Builder::new()
        .name("app-icons".into())
        .spawn(move || {
            while let Ok(first) = rx.recv() {
                let batch = std::iter::once(first)
                    .chain(rx.try_iter().take(31))
                    .collect::<Vec<_>>();
                match app_icons::resolve_pngs_in_dir(&icons, &batch) {
                    Ok(images) => {
                        if !images.is_empty() && notify.try_send(Event::AppImages(images)).is_err()
                        {
                            break;
                        }
                    }
                    Err(error) => log::warn!("Icon lookup failed: {error}"),
                }
            }
        })?;
    let _ = bus.try_send(Event::AppCache(tx));
    let _ = bus.try_send(Event::RecentApps(recent));
    Ok(())
}

pub fn capture(db: &Database) -> Result<Option<Vec<RecentTargetApp>>, String> {
    let app = foreground_app::detect_foreground_app(&crate::output::AppHandle)?;
    if app.is_self {
        return Ok(None);
    }
    app_icons::record_foreground_app_async(&app);
    let Some(target) = app.to_recent_target_app() else {
        return Ok(None);
    };
    let conn = db.connection();
    recent_apps::remember_recent_target_app_in(conn, &target).map_err(|e| e.to_string())?;
    get_recent_target_apps_in(conn)
        .map(Some)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::foreground_app::ForegroundAppInfo;

    #[test]
    fn recent_targets_survive_reopen_in_capture_order_without_creating_rules() {
        let root = tempfile::tempdir().unwrap();
        let db = Database::open(root.path()).unwrap();
        for n in [2, 4, 6, 3, 1, 5, 2] {
            let mut target = ForegroundAppInfo {
                platform: "Windows".into(),
                process_name: Some(format!("app{n}.exe")),
                process_id: 1,
                is_self: false,
                app_user_model_id: None,
                bundle_id: None,
                display_name: None,
                executable_path: None,
            }
            .to_recent_target_app()
            .unwrap();
            target.last_seen_at = format!("2026-12-01T00:00:0{n}Z");
            recent_apps::remember_recent_target_app_in(db.connection(), &target).unwrap();
        }
        db.close().unwrap();
        let db = Database::open(root.path()).unwrap();
        let apps = get_recent_target_apps_in(db.connection()).unwrap();
        assert_eq!(
            apps.iter()
                .map(|app| app.match_value.as_str())
                .collect::<Vec<_>>(),
            ["app6.exe", "app5.exe", "app4.exe", "app3.exe", "app2.exe"]
        );
        assert!(
            db.get_settings()
                .unwrap()
                .text_injection_overrides
                .is_empty()
        );
    }

    #[test]
    #[ignore = "Uses the OS file manager icon and a process-local cache. Run separately."]
    fn native_icon_worker_returns_a_png_for_the_system_file_manager() {
        let root = tempfile::tempdir().unwrap();
        let (tx, rx) = async_channel::unbounded();
        attach(root.path(), &tx).unwrap();
        let Event::AppCache(requests) = rx.try_recv().unwrap() else {
            panic!()
        };
        let _ = rx.try_recv().unwrap();
        #[cfg(target_os = "macos")]
        let (platform, key, path) = (
            "macos",
            "com.apple.finder",
            "/System/Library/CoreServices/Finder.app/Contents/MacOS/Finder",
        );
        #[cfg(windows)]
        let (platform, key, path) = (
            "windows",
            "explorer.exe",
            std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
                .join("explorer.exe")
                .to_string_lossy()
                .into_owned(),
        );
        requests
            .send(app_icons::AppIconLookupRequest {
                request_key: "test".into(),
                platform: Some(platform.into()),
                app_key: Some(key.into()),
                bundle_id: (platform == "macos").then(|| key.into()),
                app_user_model_id: None,
                executable_path: Some(path.to_owned()),
                app_name: Some("File manager".into()),
            })
            .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let result = runtime.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(8), rx.recv())
                .await
                .unwrap()
                .unwrap()
        });
        let Event::AppImages(images) = result else {
            panic!()
        };
        let image = image::load_from_memory(&images["test"]).unwrap();
        assert_eq!((image.width(), image.height()), (64, 64));
        assert!(image.to_rgba8().pixels().any(|p| p.0[3] > 0));
    }
}
