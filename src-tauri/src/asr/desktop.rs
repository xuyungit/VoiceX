//! Tauri-specific bindings for the shared local model services.
use super::{
    managed_models::ManagedModels,
    model_manager::{LocalModel, ModelManager},
    transcribe_models::{dev_vendor_subdir, TranscribeModels},
};
use std::path::PathBuf;
use tauri::{AppHandle, Emitter, Manager};

impl<M: LocalModel> ModelManager<M> {
    fn desktop(app: &AppHandle, root: PathBuf, engine: PathBuf) -> Self {
        let app = app.clone();
        Self::with_events(
            root,
            engine,
            app.state::<crate::updater::UpdateService>().work_gate(),
            None,
            move |status| {
                if let Err(e) = app.emit(M::EVENT, status) {
                    log::warn!("Model status event failed: {e}");
                }
            },
        )
    }
}
impl ManagedModels {
    pub fn init(app: &AppHandle) -> Result<(), String> {
        let engine = if cfg!(debug_assertions) {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("binaries/qwen-asr-aarch64-apple-darwin")
        } else {
            std::env::current_exe()
                .map_err(|e| e.to_string())?
                .parent()
                .ok_or("No executable directory")?
                .join("qwen-asr")
        };
        let manager = Self::desktop(
            app,
            app.path()
                .app_data_dir()
                .map_err(|e| e.to_string())?
                .join("models/qwen3-asr"),
            engine,
        );
        manager.install_global()?;
        app.manage(manager);
        Ok(())
    }
}
impl TranscribeModels {
    pub fn init(app: &AppHandle) -> Result<(), String> {
        let engine_dir = if cfg!(debug_assertions) {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("vendor/transcribe-cpp")
                .join(dev_vendor_subdir())
        } else {
            app.path()
                .resource_dir()
                .map_err(|e| e.to_string())?
                .join("transcribe-cpp")
        };
        let manager = Self::desktop(
            app,
            app.path()
                .app_data_dir()
                .map_err(|e| e.to_string())?
                .join("models/transcribe-cpp"),
            engine_dir,
        );
        manager.install_global()?;
        app.manage(manager);
        Ok(())
    }
}
