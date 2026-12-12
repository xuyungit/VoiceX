//! VoiceX-owned GGUF models for the bundled cross-platform `transcribe.cpp` engine.
//!
//! Model identities, revisions, byte lengths, and SHA-256 checksums ship with the app;
//! mirrors are transport only. Stored separately from `qwen3-asr` so macOS users can
//! keep and A/B test both local engines side by side.

use super::model_manager::{self, LeaseGuard, LocalModel, ModelInfo, ModelManager};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};
use tauri::{AppHandle, Manager};

pub use super::model_manager::Engine;
use super::model_manager::ModelFile;
pub type Catalog = model_manager::Catalog<ModelSpec>;
pub type TranscribeStatus = model_manager::Status<TranscribeSource>;
pub type TranscribeModels = ModelManager<ModelSpec>;

static GLOBAL: OnceLock<TranscribeModels> = OnceLock::new();
static CATALOG: OnceLock<Catalog> = OnceLock::new();

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSpec {
    pub id: String,
    pub label: String,
    pub revision: String,
    pub repository: String,
    pub huggingface_revision: String,
    pub files: Vec<ModelFile>,
}

pub fn catalog() -> &'static Catalog {
    CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("../../../src/shared/transcribeAsrModels.json"))
            .expect("bundled transcribe.cpp model catalog")
    })
}

pub fn default_model() -> String {
    TranscribeModels::default_model()
}

pub fn supported() -> bool {
    cfg!(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64"),
    ))
}

pub(crate) fn main_library_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "transcribe.dll"
    } else {
        "libtranscribe.dylib"
    }
}

pub(crate) const VAD_MODEL_FILENAME: &str = "silero-vad-v6.2-F32.gguf";

fn dev_vendor_subdir() -> &'static str {
    if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "windows-x86_64"
    } else {
        "macos-aarch64"
    }
}

pub fn recognition_error_message(error: &str) -> String {
    match error {
        "unsupported_platform" => {
            "本地模型（transcribe.cpp）暂不支持当前平台，请选择其他识别服务。 / Local ASR (transcribe.cpp) is not supported on this platform; select another provider.".into()
        }
        "bundled_engine_missing" if cfg!(debug_assertions) => {
            "开发引擎缺失，请确认 src-tauri/vendor/transcribe-cpp 目录完整。 / The development transcribe.cpp libraries are missing under src-tauri/vendor/transcribe-cpp.".into()
        }
        "bundled_engine_missing" => {
            "内置识别引擎缺失，请重新安装完整的 VoiceX。 / The bundled transcribe.cpp engine is missing; reinstall the complete VoiceX app.".into()
        }
        "model_in_use" => "本地模型正在切换，请稍后重试。 / The local model is being replaced; try again shortly.".into(),
        "model_not_installed" => "本地模型尚未安装，请在 ASR 设置中下载模型。 / Download the local model in ASR settings.".into(),
        "unknown_model" => "请选择有效的本地模型。 / Select an available local model.".into(),
        _ => format!("本地模型检查失败 / Local model check failed: {error}"),
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TranscribeSource {
    #[default]
    HfMirror,
    Huggingface,
}

impl LocalModel for ModelSpec {
    type Source = TranscribeSource;
    const EVENT: &'static str = "transcribe-models:updated";
    const PREFERENCE_ERROR: &'static str = "Transcribe download preference";

    fn catalog() -> &'static Catalog {
        catalog()
    }

    fn supported() -> bool {
        supported()
    }

    fn engine_available(engine: &Path) -> bool {
        engine.join(main_library_name()).is_file()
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
        // GGUF weights are memory-mapped without an INT8 sidecar cache.
        total + 64 * 1024 * 1024
    }

    fn url(&self, source: Self::Source, file: &ModelFile) -> String {
        match source {
            TranscribeSource::HfMirror => format!(
                "https://hf-mirror.com/{}/resolve/{}/{}",
                self.repository, self.huggingface_revision, file.name
            ),
            TranscribeSource::Huggingface => format!(
                "https://huggingface.co/{}/resolve/{}/{}",
                self.repository, self.huggingface_revision, file.name
            ),
        }
    }

    fn evict(id: &str) {
        super::transcribe_local_client::evict_model_cache(Some(id));
    }
}

pub struct TranscribeModelLease {
    _guard: LeaseGuard<ModelSpec>,
    pub model_file: PathBuf,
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
        GLOBAL
            .set(manager.clone())
            .map_err(|_| "Transcribe models already initialized")?;
        app.manage(manager);
        Ok(())
    }

    pub fn global() -> Result<&'static Self, String> {
        GLOBAL
            .get()
            .ok_or_else(|| "Transcribe model manager is not initialized".into())
    }

    pub fn engine_dir(&self) -> Result<PathBuf, String> {
        self.checked_engine().map(Path::to_path_buf)
    }

    pub fn vad_model_path(&self) -> Result<PathBuf, String> {
        let engine_dir = self.engine_dir()?;
        let direct = engine_dir.join(VAD_MODEL_FILENAME);
        if direct.is_file() {
            return Ok(direct);
        }
        if cfg!(debug_assertions) {
            let dev_shared = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("vendor/transcribe-cpp")
                .join(VAD_MODEL_FILENAME);
            if dev_shared.is_file() {
                return Ok(dev_shared);
            }
        }
        Err("bundled_engine_missing".into())
    }

    pub fn lease(&self, id: &str) -> Result<TranscribeModelLease, String> {
        let spec = Self::model(id)?;
        let primary_file = spec
            .files
            .first()
            .ok_or_else(|| "unknown_model".to_string())?;
        Ok(TranscribeModelLease {
            _guard: self.acquire(spec)?,
            model_file: self.directory(id).join(&primary_file.name),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr::model_storage::stage_files;
    use crate::asr::{model_install::write_json, model_manager::Phase};
    use std::{fs, time::Duration};
    use tokio_util::sync::CancellationToken;

    #[tokio::test(start_paused = true)]
    async fn replacement_waits_for_every_gguf_lease_and_the_updater() {
        let root = tempfile::tempdir().unwrap();
        let service = TranscribeModels::open(root.path().into(), root.path().into()).unwrap();
        let spec = &catalog().models[0];
        let id = &spec.id;
        let stage = service.staging(id);
        stage_files(&stage, &spec.files);
        service.publish(spec).unwrap();
        let first = service.lease(id).unwrap();
        let second = service.lease(id).unwrap();
        assert_eq!(
            first.model_file,
            service.directory(id).join(&spec.files[0].name)
        );
        if supported() {
            assert_eq!(service.remove(id, false).unwrap_err(), "model_in_use");
        }
        stage_files(&stage, &spec.files);
        let cancel = CancellationToken::new();
        let publish = service.publish_when_idle(spec, &cancel);
        tokio::pin!(publish);
        assert!(futures_util::poll!(&mut publish).is_pending());
        assert_eq!(service.lease(id).err().unwrap(), "model_in_use");
        drop(first);
        assert!(service.snapshot().models[0].in_use);
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(futures_util::poll!(&mut publish).is_pending());
        drop(second);
        assert!(!service.snapshot().models[0].in_use);
        let install = service.0.work_gate.try_install().unwrap();
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(futures_util::poll!(&mut publish).is_pending());
        assert!(stage.is_dir());
        drop(install);
        tokio::time::timeout(Duration::from_secs(2), publish)
            .await
            .unwrap()
            .unwrap();
        assert!(!stage.exists());
        assert!(service.installed(spec).unwrap());
    }

    #[test]
    fn reopening_restores_gguf_and_keeps_the_selected_mirror_and_partial() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let spec = &catalog().models[0];
        let service = TranscribeModels::open(root.into(), root.into()).unwrap();
        let stage = service.staging(&spec.id);
        stage_files(&stage, &spec.files);
        service.publish(spec).unwrap();
        fs::rename(
            service.directory(&spec.id),
            root.join(format!(".backup-{}", spec.id)),
        )
        .unwrap();
        fs::create_dir(&stage).unwrap();
        fs::write(stage.join(&spec.files[0].name), b"partial").unwrap();
        write_json(&root.join("source.json"), &TranscribeSource::Huggingface).unwrap();
        drop(service);
        let reopened = TranscribeModels::open(root.into(), root.into()).unwrap();
        let status = reopened.snapshot();
        assert_eq!(status.source, TranscribeSource::Huggingface);
        assert!(status.models[0].installed);
        assert_eq!(status.models[0].downloaded_bytes, 7);
        assert!(reopened.lease(&spec.id).is_ok());
        assert!(reopened.lease("../other-model").is_err());
    }

    #[test]
    fn bundled_catalog_loads_and_defaults_to_q4_k_m() {
        let cat = catalog();
        assert_eq!(cat.engine.version, "0.6.0");
        assert_eq!(default_model(), "qwen3-asr-0.6b-q4_k_m");
        assert!(cat.models.len() >= 2);
        for spec in &cat.models {
            assert!(!spec.files.is_empty());
            for file in &spec.files {
                assert_eq!(file.sha256.len(), 64);
                assert!(file.bytes > 0);
            }
        }
    }

    #[test]
    fn source_urls_point_to_hf_mirror_and_huggingface() {
        let spec = &catalog().models[0];
        let file = &spec.files[0];
        let mirror = spec.url(TranscribeSource::HfMirror, file);
        let hf = spec.url(TranscribeSource::Huggingface, file);
        assert!(
            mirror.starts_with("https://hf-mirror.com/handy-computer/Qwen3-ASR-0.6B-gguf/resolve/")
        );
        assert!(
            hf.starts_with("https://huggingface.co/handy-computer/Qwen3-ASR-0.6B-gguf/resolve/")
        );
        assert!(mirror.ends_with("/Qwen3-ASR-0.6B-Q4_K_M.gguf"));
        assert!(hf.ends_with("/Qwen3-ASR-0.6B-Q4_K_M.gguf"));
    }

    #[test]
    fn vendored_engine_exists_for_current_platform() {
        if supported() {
            let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("vendor/transcribe-cpp")
                .join(dev_vendor_subdir());
            assert!(
                dir.join(main_library_name()).is_file(),
                "expected vendored library at {}",
                dir.join(main_library_name()).display()
            );
            let vad = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("vendor/transcribe-cpp")
                .join(VAD_MODEL_FILENAME);
            assert!(
                vad.is_file(),
                "expected vendored Silero VAD model at {}",
                vad.display()
            );
        }
    }

    #[test]
    fn verifying_resumed_files_keeps_progress_and_disk_usage_monotonic() {
        let dir = tempfile::tempdir().unwrap();
        let manager = TranscribeModels::new(dir.path().into(), dir.path().join("engine"));
        let id = &catalog().models[0].id;
        for (phase, speed, bytes, expected) in [
            (Phase::Downloading, 25, 100, 100),
            (Phase::Verifying, 0, 70, 100),
            (Phase::Downloading, 30, 120, 120),
        ] {
            manager.progress(id, phase, speed, bytes);
            let model = &manager.snapshot().models[0];
            assert_eq!((model.phase, model.speed_bytes_per_second), (phase, speed));
            assert_eq!(model.downloaded_bytes, expected);
            assert_eq!(model.disk_bytes, expected);
        }
    }
}
