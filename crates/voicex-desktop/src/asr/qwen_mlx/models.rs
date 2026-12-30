//! A single install receipt covers the native worker plus two independent,
//! revision-pinned Hugging Face repositories. Only metadata ships with VoiceX.
use super::MODEL;
use crate::asr::{
    model_download::{self, extract_files, verify_files},
    model_manager::{Catalog, Engine, LocalModel, ModelFile, ModelInfo, ModelManager},
};
use serde::Deserialize;
use std::{collections::HashMap, fs, io, path::Path, sync::OnceLock};
use tokio_util::sync::CancellationToken;

pub const ID: &str = "qwen3-asr-0.6b-mlx-4bit";
pub(super) const WORKER: &str = "voicex-mlx-asr";
pub type Models = ModelManager<Spec>;
static GLOBAL: OnceLock<Models> = OnceLock::new();

pub fn supported() -> bool {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        static SUPPORTED: OnceLock<bool> = OnceLock::new();
        *SUPPORTED.get_or_init(|| {
            objc2_foundation::NSProcessInfo::processInfo()
                .operatingSystemVersion()
                .majorVersion
                >= 15
        })
    }
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    false
}

impl Models {
    pub fn install_global(self) -> Result<(), String> {
        GLOBAL
            .set(self)
            .map_err(|_| "MLX already initialized".into())
    }
    pub fn global() -> Result<&'static Self, String> {
        GLOBAL.get().ok_or_else(|| "MLX is unavailable".into())
    }
}

#[derive(Deserialize)]
struct Runtime {
    version: String,
    archive: ModelFile,
    files: Vec<ModelFile>,
}

#[derive(Deserialize)]
struct Weights {
    repository: String,
    revision: String,
    files: Vec<ModelFile>,
}

#[derive(Deserialize)]
struct Manifest {
    runtime: Runtime,
    asr06: Weights,
    draft06: Weights,
}

#[derive(Clone)]
pub struct Spec {
    revision: String,
    downloads: Vec<ModelFile>,
    urls: HashMap<String, String>,
    files: Vec<ModelFile>,
    runtime_count: usize,
}

impl Spec {
    pub(super) fn verify_runtime(&self, dir: &Path, cancel: &CancellationToken) -> io::Result<()> {
        verify_files(&self.files[..self.runtime_count], dir, cancel)
    }

    fn unpack(&self, stage: &Path, cancel: &CancellationToken) -> io::Result<()> {
        let archive = stage.join(&self.downloads[0].name);
        let input = flate2::read::GzDecoder::new(io::BufReader::new(fs::File::open(&archive)?));
        let mut pending: Vec<_> = self.files[..self.runtime_count].iter().collect();
        extract_files(input, stage, &mut pending, cancel)?;
        if !pending.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Incomplete MLX runtime",
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(stage.join(WORKER), fs::Permissions::from_mode(0o700))?;
        }
        fs::remove_file(archive)
    }
}

impl LocalModel for Spec {
    type Source = ();
    const EVENT: &'static str = "qwen-mlx:updated";
    const PREFERENCE_ERROR: &'static str = "MLX download preference";

    fn catalog() -> &'static Catalog<Self> {
        static CATALOG: OnceLock<Catalog<Spec>> = OnceLock::new();
        CATALOG.get_or_init(|| {
            let Manifest {
                runtime,
                asr06,
                draft06,
            } = serde_json::from_str(include_str!(
                "../../../../../assets/config/asr/qwen_mlx.json"
            ))
            .expect("MLX manifest");
            let Runtime {
                version,
                archive,
                mut files,
            } = runtime;
            let runtime_count = files.len();
            let runtime_url = format!(
                "https://github.com/xuyungit/VoiceX/releases/download/mlx-asr-runtime-{version}/{}",
                archive.name
            );
            let mut urls = HashMap::from([(archive.name.clone(), runtime_url)]);
            let mut downloads = vec![archive];
            let revision = format!("{version}-{}-{}", asr06.revision, draft06.revision);
            for weights in [asr06, draft06] {
                for file in weights.files {
                    let (_, name) = file.name.split_once('/').expect("MLX model directory");
                    let url = format!(
                        "https://huggingface.co/{}/resolve/{}/{name}",
                        weights.repository, weights.revision
                    );
                    urls.insert(file.name.clone(), url);
                    files.push(file.clone());
                    downloads.push(file);
                }
            }
            Catalog {
                engine: Engine { version },
                models: vec![Spec {
                    revision,
                    downloads,
                    urls,
                    files,
                    runtime_count,
                }],
            }
        })
    }
    fn supported() -> bool {
        supported()
    }
    fn engine_available(_: &Path) -> bool {
        supported()
    }
    fn info(&self) -> ModelInfo<'_> {
        ModelInfo {
            id: ID,
            label: MODEL,
            revision: &self.revision,
            files: &self.downloads,
        }
    }
    fn installed_files(&self) -> &[ModelFile] {
        &self.files
    }
    fn required_space(&self) -> u64 {
        self.downloads[0].bytes + self.files.iter().map(|f| f.bytes).sum::<u64>()
    }
    fn url(&self, _: (), file: &ModelFile) -> String {
        self.urls[&file.name].clone()
    }
    fn prepare_install(&self, stage: &Path, cancel: &CancellationToken) -> Result<(), String> {
        self.unpack(stage, cancel).map_err(|e| match e.kind() {
            io::ErrorKind::InvalidData => model_download::corrupt(e),
            _ => e.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mlx_install_requires_both_checkpoints_and_the_worker() {
        let spec = Models::model(ID).unwrap();
        let names: std::collections::HashSet<_> = spec
            .installed_files()
            .iter()
            .map(|f| f.name.as_str())
            .collect();
        for name in [
            WORKER,
            "mlx.metallib",
            "asr06/model.safetensors",
            "draft06/model.safetensors",
        ] {
            assert!(names.contains(name));
        }
        assert!(!names.contains(spec.downloads[0].name.as_str()));
        assert_eq!(spec.downloads.len(), spec.urls.len());
    }

    #[tokio::test]
    #[ignore = "downloads the MLX worker and both pinned checkpoints on Apple Silicon"]
    async fn install_mlx_from_upstream() {
        let root = std::path::PathBuf::from(std::env::var_os("VOICEX_MLX_TEST_ROOT").unwrap());
        let manager = Models::open(root.clone(), root).unwrap();
        let spec = Models::model(ID).unwrap();
        manager.install(ID, (), false).await.unwrap();
        manager.check_ready(ID).unwrap();
        let lease = manager.acquire(spec).unwrap();
        verify_files(
            spec.installed_files(),
            &manager.directory(ID),
            &CancellationToken::new(),
        )
        .unwrap();
        assert!(manager.remove(ID, false).is_err());
        drop(lease);
    }
}
