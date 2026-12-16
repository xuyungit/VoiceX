//! The icon cache and observer share a connection to the selected profile directory.
//! Neither needs the dictation worker to persist background updates.
use crate::{
    Bus, Event, app_icons,
    foreground_app::{self, RecentTargetApp},
};
use std::path::Path;
use voicex_core::storage::{Database, recent_apps, recent_apps::get_recent_target_apps_in};
pub use voicex_desktop::storage::with_db;

pub fn attach(dir: &Path, bus: &Bus) -> anyhow::Result<()> {
    let db = Database::open(dir)?;
    let recent = get_recent_target_apps_in(db.connection())?;
    voicex_desktop::storage::attach(db.into_connection())?;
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
                        let images: std::collections::HashMap<_, _> = images
                            .into_iter()
                            .filter_map(|(key, png)| {
                                let mut pixels = image::load_from_memory_with_format(
                                    &png,
                                    image::ImageFormat::Png,
                                )
                                .inspect_err(|e| log::warn!("Icon decode failed: {e}"))
                                .ok()?
                                .into_rgba8();
                                for pixel in pixels.chunks_exact_mut(4) {
                                    pixel.swap(0, 2);
                                }
                                let frame = image::Frame::new(pixels);
                                Some((
                                    key,
                                    std::sync::Arc::new(gpui_kit::RenderImage::new([frame])),
                                ))
                            })
                            .collect();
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
    let app = foreground_app::detect_foreground_app(&crate::output::MainThread::Native)?;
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

/// Writable files must never alias a different profile.
pub fn private_dir(root: &std::path::Path, name: &str) -> anyhow::Result<std::path::PathBuf> {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir)?;
    anyhow::ensure!(
        dir.canonicalize()? == root.canonicalize()?.join(name),
        "Unexpected profile subdirectory: {name}"
    );
    for entry in std::fs::read_dir(&dir)? {
        let entry = entry?;
        anyhow::ensure!(
            !entry.file_type()?.is_symlink(),
            "Link in profile subdirectory: {name}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = entry.metadata()?;
            anyhow::ensure!(
                !meta.is_file() || meta.nlink() == 1,
                "Hard link in profile subdirectory: {name}"
            );
        }
        #[cfg(windows)]
        {
            use std::os::windows::{fs::MetadataExt, io::AsRawHandle};
            use windows::Win32::{
                Foundation::HANDLE,
                Storage::FileSystem::{
                    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
                    GetFileInformationByHandle,
                },
            };
            let meta = entry.metadata()?;
            anyhow::ensure!(
                meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
                "Link in profile subdirectory: {name}"
            );
            if meta.is_file() {
                let file = std::fs::File::open(entry.path())?;
                let mut info = BY_HANDLE_FILE_INFORMATION::default();
                unsafe {
                    GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info)?;
                }
                anyhow::ensure!(
                    info.nNumberOfLinks == 1,
                    "Hard link in profile subdirectory: {name}"
                );
            }
        }
    }
    Ok(dir)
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
        let data = images["test"].as_bytes(0).unwrap();
        assert_eq!(data.len(), 64 * 64 * 4);
        assert!(data.chunks_exact(4).any(|p| p[3] > 0));
    }
}
