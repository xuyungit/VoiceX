//! VoiceX-owned Qwen models. No remote catalog or model updater: identities,
//! revisions and checksums ship with the app.

use super::model_manager::{self, LeaseGuard, LocalModel, ModelInfo, ModelManager};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};
use tauri::{AppHandle, Manager};

pub use super::model_manager::{Engine, ModelFile, ModelStatus, Phase};
pub type Catalog = model_manager::Catalog<ModelSpec>;
pub type Status = model_manager::Status<Source>;
pub type ManagedModels = ModelManager<ModelSpec>;

static GLOBAL: OnceLock<ManagedModels> = OnceLock::new();
static CATALOG: OnceLock<Catalog> = OnceLock::new();

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSpec {
    pub id: String,
    pub label: String,
    pub revision: String,
    pub repository: String,
    pub huggingface_revision: String,
    pub modelscope_revision: String,
    pub files: Vec<ModelFile>,
}

pub fn catalog() -> &'static Catalog {
    CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("../../../src/shared/localAsrModels.json"))
            .expect("bundled model catalog")
    })
}

pub fn default_model() -> String {
    ManagedModels::default_model()
}

pub fn supported() -> bool {
    cfg!(all(target_os = "macos", target_arch = "aarch64"))
}

pub fn recognition_error_message(error: &str) -> String {
    match error {
        "unsupported_platform" => "本地识别仅支持 Apple Silicon Mac，请选择其他识别服务。 / Local recognition requires an Apple Silicon Mac; select another provider.".into(),
        "bundled_engine_missing" if cfg!(debug_assertions) => "开发引擎缺失，请用 pnpm tauri dev 重新启动。 / The development engine is missing; restart with pnpm tauri dev.".into(),
        "bundled_engine_missing" => "内置识别引擎缺失，请重新安装完整的 VoiceX。 / The bundled engine is missing; reinstall the complete VoiceX app.".into(),
        "model_in_use" => "本地模型正在切换，请稍后重试。 / The local model is being replaced; try again shortly.".into(),
        "model_not_installed" => "本地模型尚未安装，请在 ASR 设置中下载模型。 / Download the local model in ASR settings.".into(),
        "unknown_model" => "请选择有效的本地模型。 / Select an available local model.".into(),
        _ => format!("本地模型检查失败 / Local model check failed: {error}"),
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    #[default]
    Modelscope,
    Huggingface,
}

impl LocalModel for ModelSpec {
    type Source = Source;
    const EVENT: &'static str = "local-models:updated";
    const PREFERENCE_ERROR: &'static str = "Download preference";

    fn catalog() -> &'static Catalog {
        catalog()
    }

    fn supported() -> bool {
        supported()
    }

    fn engine_available(engine: &Path) -> bool {
        engine.is_file()
    }

    fn info(&self) -> ModelInfo<'_> {
        ModelInfo {
            id: &self.id,
            label: &self.label,
            revision: &self.revision,
            files: &self.files,
        }
    }

    fn required_space(&self) -> u64 {
        let total: u64 = self.files.iter().map(|file| file.bytes).sum();
        // Reserve space for the engine's generated INT8 cache.
        total + total / 2
    }

    fn url(&self, source: Self::Source, file: &ModelFile) -> String {
        match source {
            Source::Huggingface => format!(
                "https://huggingface.co/{}/resolve/{}/{}",
                self.repository, self.huggingface_revision, file.name
            ),
            Source::Modelscope => format!(
                "https://modelscope.cn/api/v1/models/{}/repo?Revision={}&FilePath={}",
                self.repository, self.modelscope_revision, file.name
            ),
        }
    }
}

pub struct ModelLease {
    _guard: LeaseGuard<ModelSpec>,
    pub path: PathBuf,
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

    pub fn global() -> Result<&'static Self, String> {
        GLOBAL
            .get()
            .ok_or_else(|| "Local model manager is not initialized".into())
    }

    pub fn install_global(&self) -> Result<(), String> {
        GLOBAL
            .set(self.clone())
            .map_err(|_| "Local models already initialized".into())
    }

    pub fn engine(&self) -> Result<PathBuf, String> {
        self.checked_engine().map(Path::to_path_buf)
    }

    pub fn lease(&self, id: &str) -> Result<ModelLease, String> {
        let spec = Self::model(id)?;
        Ok(ModelLease {
            _guard: self.acquire(spec)?,
            path: self.directory(id),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, time::Duration};
    use tokio_util::sync::CancellationToken;

    #[test]
    fn constructing_the_app_service_does_not_open_broken_storage() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("models");
        fs::write(&root, b"not a directory").unwrap();
        let service = ManagedModels::new(root.clone(), directory.path().join("engine"));
        assert!(!service.0.inner.lock().unwrap().initialized);
        assert!(service.refresh_storage().is_err());
        fs::remove_file(&root).unwrap();
        fs::create_dir(&root).unwrap();
        fs::write(root.join("source.json"), b"invalid json").unwrap();
        assert!(service
            .refresh_storage()
            .unwrap_err()
            .contains("Download preference"));
        fs::write(root.join("source.json"), b"\"huggingface\"").unwrap();
        service.refresh_storage().unwrap();
        assert_eq!(service.snapshot().source, Source::Huggingface);
    }

    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    #[test]
    fn unsupported_platform_status_never_creates_model_storage() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("models");
        let service = ManagedModels::new(root.clone(), directory.path().join("engine"));
        assert!(!service.status().unwrap().supported);
        assert!(!root.exists());
    }

    #[test]
    fn progress_and_event_snapshots_do_not_need_access_to_model_folders() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("models");
        let service = ManagedModels::open(root.clone(), directory.path().join("engine")).unwrap();
        fs::remove_dir_all(&root).unwrap();
        fs::write(&root, b"filesystem access would fail").unwrap();
        let id = &catalog().models[0].id;
        service.progress(id, Phase::Downloading, 100, 1000);
        service.progress(id, Phase::Verifying, 0, 500);
        let status = service.snapshot();
        assert_eq!(status.models[0].downloaded_bytes, 1000);
        assert_eq!(status.models[0].disk_bytes, 1000);
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn preflight_is_cached_but_the_actual_lease_revalidates_files() {
        let root = tempfile::tempdir().unwrap();
        let engine = root.path().join("engine");
        fs::write(&engine, b"engine").unwrap();
        let service = ManagedModels::open(root.path().into(), engine).unwrap();
        let spec = &catalog().models[0];
        staged_files(&service, spec);
        service.publish(spec).unwrap();
        service.status().unwrap();
        fs::remove_file(service.directory(&spec.id).join("voicex-model.json")).unwrap();
        service.check_ready(&spec.id).unwrap();
        assert!(service.0.inner.lock().unwrap().leases.is_empty());
        assert_eq!(
            service.lease(&spec.id).err().unwrap(),
            "model_not_installed"
        );
        service.progress(&spec.id, Phase::WaitingForIdle, 0, 0);
        let error = service.check_ready(&spec.id).unwrap_err();
        assert_eq!(error, "model_in_use");
        assert!(!recognition_error_message(&error).contains("Download"));
        assert!(recognition_error_message("permission denied").contains("permission denied"));
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[tokio::test]
    async fn deleting_another_model_leaves_the_current_download_running() {
        let root = tempfile::tempdir().unwrap();
        let service = ManagedModels::open(root.path().into(), root.path().join("engine")).unwrap();
        let a = &catalog().models[0];
        let b = &catalog().models[1];
        staged_files(&service, a);
        service.publish(a).unwrap();
        for spec in [a, b] {
            fs::create_dir_all(service.staging(&spec.id)).unwrap();
            fs::write(service.staging(&spec.id).join("config.json"), b"partial").unwrap();
        }
        let cancel = service
            .0
            .inner
            .lock()
            .unwrap()
            .begin_download(&b.id, Source::default(), |_| Ok(()))
            .unwrap();
        service.pause(&a.id).await.unwrap();
        service.remove(&a.id, true).unwrap();
        assert!(service.installed(a).unwrap());
        service.remove(&a.id, false).unwrap();
        assert!(!service.directory(&a.id).exists());
        assert!(!cancel.is_cancelled());
        assert_eq!(
            fs::read(service.staging(&b.id).join("config.json")).unwrap(),
            b"partial"
        );
        assert!(service.0.inner.lock().unwrap().downloading(&b.id));
    }

    #[tokio::test]
    async fn verified_publication_waits_for_installation_and_can_be_cancelled() {
        for should_cancel in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let service =
                ManagedModels::open(root.path().into(), root.path().join("engine")).unwrap();
            let spec = &catalog().models[0];
            // Sparse weights are deliberately not checksum-valid: this tests
            // publishing already-verified files, with no second hash/download.
            staged_files(&service, spec);
            let install = service.0.work_gate.try_install().unwrap();
            let cancel = CancellationToken::new();
            let task_service = service.clone();
            let task_cancel = cancel.clone();
            let task =
                tokio::spawn(
                    async move { task_service.publish_when_idle(spec, &task_cancel).await },
                );
            tokio::time::timeout(Duration::from_secs(2), async {
                while service.snapshot().models[0].phase != Phase::WaitingForIdle {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert!(!task.is_finished());
            assert!(service.staging(&spec.id).exists());
            if should_cancel {
                cancel.cancel();
                assert_eq!(
                    tokio::time::timeout(Duration::from_secs(2), task)
                        .await
                        .unwrap()
                        .unwrap()
                        .unwrap_err(),
                    "cancelled"
                );
                assert!(service.staging(&spec.id).exists());
            } else {
                drop(install);
                tokio::time::timeout(Duration::from_secs(2), task)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                assert!(service.installed(spec).unwrap());
                assert!(!service.staging(&spec.id).exists());
            }
        }
    }
    #[test]
    fn catalog_pins_all_files_and_both_sources_to_revisions() {
        for spec in &catalog().models {
            assert_eq!(spec.huggingface_revision.len(), 40);
            assert_eq!(spec.modelscope_revision.len(), 40);
            let file = &spec.files[0];
            assert!(spec
                .url(Source::Modelscope, file)
                .contains(&spec.modelscope_revision));
            assert!(spec
                .url(Source::Huggingface, file)
                .contains(&spec.huggingface_revision));
            for file in &spec.files {
                assert_eq!(file.sha256.len(), 64);
                assert!(file.bytes > 0);
                assert!(!file.name.contains('/'));
            }
        }
    }
    #[test]
    fn partial_downloads_survive_reopening_and_unknown_paths_are_rejected() {
        let root = tempfile::tempdir().unwrap();
        let service = ManagedModels::open(root.path().into(), root.path().join("engine")).unwrap();
        let spec = &catalog().models[0];
        fs::create_dir_all(service.staging(&spec.id)).unwrap();
        fs::write(service.staging(&spec.id).join("config.json"), b"partial").unwrap();
        let reopened = ManagedModels::open(root.path().into(), root.path().join("engine")).unwrap();
        let status = reopened.status().unwrap();
        assert_eq!(status.models[0].phase, Phase::Paused);
        assert_eq!(status.models[0].downloaded_bytes, 7);
        assert!(ManagedModels::model("../../other-data").is_err());
        assert!(reopened.lease(&spec.id).is_err());
    }

    fn staged_files(service: &ManagedModels, spec: &ModelSpec) {
        crate::asr::model_storage::stage_files(&service.staging(&spec.id), &spec.files);
    }

    #[test]
    fn recovery_keeps_the_last_usable_installation_when_new_weights_are_incomplete() {
        let root = tempfile::tempdir().unwrap();
        let open = || ManagedModels::open(root.path().into(), root.path().join("engine")).unwrap();
        let spec = &catalog().models[0];
        let service = open();
        staged_files(&service, spec);
        service.publish(spec).unwrap();
        let live = service.directory(&spec.id);
        let backup = root.path().join(format!(".backup-{}", spec.id));
        fs::rename(&live, &backup).unwrap();
        fs::create_dir(&live).unwrap();
        fs::copy(
            backup.join("voicex-model.json"),
            live.join("voicex-model.json"),
        )
        .unwrap();
        drop(service);
        let recovered = open();
        assert!(
            recovered.lease(&spec.id).is_ok(),
            "lost usable backup: {}",
            !backup.exists()
        );
        assert!(open().installed(spec).unwrap());
    }

    #[test]
    fn receipt_failure_keeps_the_installed_model_usable() {
        let root = tempfile::tempdir().unwrap();
        let service = ManagedModels::open(root.path().into(), root.path().join("engine")).unwrap();
        let spec = &catalog().models[0];
        staged_files(&service, spec);
        service.publish(spec).unwrap();
        staged_files(&service, spec);
        fs::create_dir(service.staging(&spec.id).join("voicex-model.json")).unwrap();
        assert!(service.publish(spec).is_err());
        assert!(service.lease(&spec.id).is_ok());
    }

    #[test]
    fn replacement_is_atomic_and_an_interrupted_replacement_is_recovered() {
        let root = tempfile::tempdir().unwrap();
        let service = ManagedModels::open(root.path().into(), root.path().join("engine")).unwrap();
        let spec = &catalog().models[0];
        staged_files(&service, spec);
        service.publish(spec).unwrap();
        assert!(service.installed(spec).unwrap());
        fs::write(
            service.directory(&spec.id).join("qwen-asr-int8.sidecar"),
            b"generated cache",
        )
        .unwrap();
        staged_files(&service, spec);
        assert!(service.lease(&spec.id).is_ok());
        service.publish(spec).unwrap();
        assert!(!service
            .directory(&spec.id)
            .join("qwen-asr-int8.sidecar")
            .exists());
        let backup = root.path().join(format!(".backup-{}", spec.id));
        fs::rename(service.directory(&spec.id), backup).unwrap();
        let reopened = ManagedModels::open(root.path().into(), root.path().join("engine")).unwrap();
        assert!(reopened.installed(spec).unwrap());
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[test]
    fn deletion_waits_for_recognition_and_removes_only_the_managed_model() {
        let root = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        fs::write(external.path().join("keep"), b"external model").unwrap();
        let service = ManagedModels::open(root.path().into(), root.path().join("engine")).unwrap();
        let spec = &catalog().models[0];
        staged_files(&service, spec);
        service.publish(spec).unwrap();
        let lease = service.lease(&spec.id).unwrap();
        assert_eq!(service.remove(&spec.id, false).unwrap_err(), "model_in_use");
        drop(lease);
        service.remove(&spec.id, false).unwrap();
        assert!(!service.directory(&spec.id).exists());
        assert!(external.path().join("keep").exists());
    }
}
