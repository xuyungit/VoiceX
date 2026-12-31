//! Install the worker and decoder once. Each CustomVoice size has its own
//! receipt, so adding or removing a size never rewrites the other one.
pub use crate::asr::qwen_mlx::supported;
use crate::asr::{
    model_download,
    model_manager::{Catalog, Engine, LocalModel, ModelFile, ModelInfo, ModelManager},
};
use serde::Deserialize;
use std::{path::Path, sync::OnceLock};

pub const RUNTIME: &str = "runtime";
pub const DECODER: &str = "speech_tokenizer";
pub const SMALL: &str = "0.6b";
pub const LARGE: &str = "1.7b";
pub const SIZES: [&str; 2] = [SMALL, LARGE];
pub const PACKAGES: [&str; 4] = [RUNTIME, DECODER, SMALL, LARGE];
pub(super) const WORKER: &str = "voicex-mlx-tts";
pub type Models = ModelManager<Package>;
static GLOBAL: OnceLock<Models> = OnceLock::new();
pub fn register(manager: Models) -> Result<(), String> {
    GLOBAL
        .set(manager)
        .map_err(|_| "Qwen3-TTS already initialized".into())
}
pub fn models() -> Result<&'static Models, String> {
    GLOBAL
        .get()
        .ok_or_else(|| "Qwen3-TTS is unavailable".into())
}

#[derive(Deserialize)]
struct Runtime {
    version: String,
    archive: ModelFile,
    files: Vec<ModelFile>,
}
#[derive(Deserialize)]
struct Weights {
    id: String,
    revision: String,
    repository: String,
    prefix: String,
    files: Vec<ModelFile>,
}
#[derive(Deserialize)]
struct Manifest {
    runtime: Runtime,
    models: Vec<Weights>,
}
#[derive(Clone)]
pub struct Package {
    id: String,
    revision: String,
    base: String,
    downloads: Vec<ModelFile>,
    unpacked: Option<Vec<ModelFile>>,
}

pub fn label(id: &str) -> &'static str {
    match id {
        RUNTIME => "MLX",
        DECODER => "Qwen3-TTS Tokenizer",
        SMALL => "Qwen3-TTS 0.6B",
        LARGE => "Qwen3-TTS 1.7B",
        _ => "Unknown",
    }
}
impl LocalModel for Package {
    type Source = ();
    const EVENT: &'static str = "qwen-tts:updated";
    const PREFERENCE_ERROR: &'static str = "Qwen3-TTS download preference";
    fn catalog() -> &'static Catalog<Self> {
        static CATALOG: OnceLock<Catalog<Package>> = OnceLock::new();
        CATALOG.get_or_init(||{
            let manifest:Manifest=serde_json::from_str(include_str!("../../../../../assets/config/reading/qwen_mlx.json")).expect("Qwen3-TTS manifest");
            let Runtime {version,archive,files}=manifest.runtime;
            let mut models=vec![Package {
                id:RUNTIME.into(),revision:version.clone(),
                base:format!("https://github.com/xuyungit/VoiceX/releases/download/mlx-tts-runtime-{version}/"),
                downloads:vec![archive],unpacked:Some(files),
            }];
            models.extend(manifest.models.into_iter().map(|w|Package{
                id:w.id,
                base:format!("https://huggingface.co/{}/resolve/{}/{}",w.repository,w.revision,w.prefix),
                revision:w.revision,
                downloads:w.files,unpacked:None,
            }));
            Catalog{engine:Engine{version},models}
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
            id: &self.id,
            label: label(&self.id),
            revision: &self.revision,
            files: &self.downloads,
        }
    }
    fn installed_files(&self) -> &[ModelFile] {
        self.unpacked.as_deref().unwrap_or(&self.downloads)
    }
    fn required_space(&self) -> u64 {
        self.downloads
            .iter()
            .chain(self.unpacked.iter().flatten())
            .map(|f| f.bytes)
            .sum()
    }
    fn url(&self, _: (), file: &ModelFile) -> String {
        format!("{}{}", self.base, file.name)
    }
    fn prepare_install(
        &self,
        stage: &Path,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<(), String> {
        if let Some(files) = &self.unpacked {
            model_download::unpack_runtime(stage, &self.downloads[0], files, WORKER, cancel)?;
        }
        Ok(())
    }
}

pub fn required(size: &str) -> Result<[&'static str; 3], String> {
    let id = SIZES
        .into_iter()
        .find(|&s| s == size)
        .ok_or("Invalid Qwen3-TTS model")?;
    Ok([RUNTIME, DECODER, id])
}
static OPERATIONS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
pub async fn install(ids: Vec<&'static str>, restart: bool) -> Result<(), String> {
    let _operation = OPERATIONS.try_lock().map_err(|_| "download_in_progress")?;
    let manager = models()?;
    for id in ids {
        if manager.check_ready(id).is_err() {
            manager.install(id, (), restart).await?;
        }
    }
    Ok(())
}
pub fn remove(id: &str) -> Result<(), String> {
    let _operation = OPERATIONS.try_lock().map_err(|_| "download_in_progress")?;
    models()?.remove(id, false)
}
