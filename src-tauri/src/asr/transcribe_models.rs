//! VoiceX-owned GGUF models for the bundled cross-platform `transcribe.cpp` engine.
//!
//! Model identities, revisions, byte lengths, and SHA-256 checksums ship with the app;
//! mirrors are transport only. Stored separately from `qwen3-asr` so macOS users can
//! keep and A/B test both local engines side by side.

use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager};
use tokio_util::sync::CancellationToken;

use super::managed_models::{ModelFile, ModelStatus, Phase};

const EVENT: &str = "transcribe-models:updated";
static GLOBAL: OnceLock<TranscribeModels> = OnceLock::new();
static CATALOG: OnceLock<Catalog> = OnceLock::new();

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Catalog {
    pub engine: Engine,
    pub models: Vec<ModelSpec>,
}

#[derive(Deserialize)]
pub struct Engine {
    pub version: String,
}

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
    catalog()
        .models
        .first()
        .expect("bundled transcribe.cpp model catalog is not empty")
        .id
        .clone()
}

fn model(id: &str) -> Result<&'static ModelSpec, String> {
    catalog()
        .models
        .iter()
        .find(|m| m.id == id)
        .ok_or_else(|| "unknown_model".into())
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

impl TranscribeSource {
    fn url(self, spec: &ModelSpec, file: &ModelFile) -> String {
        match self {
            Self::HfMirror => format!(
                "https://hf-mirror.com/{}/resolve/{}/{}",
                spec.repository, spec.huggingface_revision, file.name
            ),
            Self::Huggingface => format!(
                "https://huggingface.co/{}/resolve/{}/{}",
                spec.repository, spec.huggingface_revision, file.name
            ),
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscribeStatus {
    pub supported: bool,
    pub platform: &'static str,
    pub architecture: &'static str,
    pub engine_available: bool,
    pub engine_version: String,
    pub source: TranscribeSource,
    pub models: Vec<ModelStatus>,
}

#[derive(Clone)]
pub struct TranscribeModels(Arc<Service>);

struct Service {
    root: PathBuf,
    engine_dir: PathBuf,
    app: Option<AppHandle>,
    work_gate: crate::work_gate::WorkGate,
    inner: Mutex<Inner>,
}

#[derive(Clone, Default)]
struct ModelFiles {
    installed: bool,
    installed_bytes: u64,
    downloaded_bytes: u64,
    partial_bytes: u64,
    error: Option<String>,
}

#[derive(Default)]
struct Inner {
    initialized: bool,
    engine_available: bool,
    files: HashMap<String, ModelFiles>,
    job: Option<Job>,
    states: HashMap<String, (Phase, Option<String>, u64)>,
    leases: HashMap<String, usize>,
    source: TranscribeSource,
}

struct Job {
    id: String,
    cancel: CancellationToken,
    done: CancellationToken,
}

pub struct TranscribeModelLease {
    manager: TranscribeModels,
    id: String,
    pub model_file: PathBuf,
}

impl Drop for TranscribeModelLease {
    fn drop(&mut self) {
        let mut state = self.manager.0.inner.lock().unwrap();
        if let Err(error) = self.manager.refresh_model(&mut state, &self.id) {
            log::warn!("Cannot refresh transcribe local model after recognition: {error}");
            state.files.entry(self.id.clone()).or_default().error = Some(error);
        }
        *state
            .leases
            .get_mut(&self.id)
            .expect("active transcribe model lease") -= 1;
        drop(state);
        self.manager.emit();
    }
}

fn metadata_len(path: &Path) -> Result<u64, String> {
    match fs::metadata(path) {
        Ok(m) => Ok(m.len()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(e.to_string()),
    }
}

/// GGUF weights are memory-mapped without an extra quantized sidecar cache;
/// keep 64 MiB of headroom above the remaining download size.
const DOWNLOAD_HEADROOM_BYTES: u64 = 64 * 1024 * 1024;

/// Checks whether the filesystem has enough room for the download.
/// When `restart` is true, existing staging files will be deleted before downloading,
/// so their reclaimed bytes count toward available space.
fn has_sufficient_space_for_download(
    available_bytes: u64,
    staging_bytes: u64,
    total_bytes: u64,
    restart: bool,
) -> bool {
    if restart {
        let effective_available = available_bytes.saturating_add(staging_bytes);
        effective_available >= total_bytes.saturating_add(DOWNLOAD_HEADROOM_BYTES)
    } else {
        let remaining = total_bytes.saturating_sub(staging_bytes.min(total_bytes));
        available_bytes >= remaining.saturating_add(DOWNLOAD_HEADROOM_BYTES)
    }
}

fn disk_bytes(path: &Path) -> Result<u64, String> {
    if !path.exists() {
        return Ok(0);
    }
    let mut total = 0;
    for entry in fs::read_dir(path).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        if kind.is_dir() {
            total += disk_bytes(&entry.path())?;
        } else if kind.is_file() {
            total += entry.metadata().map_err(|e| e.to_string())?.len();
        }
    }
    Ok(total)
}

fn remove_directory(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
            Err("Managed model directory is a symbolic link".into())
        }
        Ok(_) => fs::remove_dir_all(path).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let temporary = path.with_extension("json.tmp");
    fs::write(
        &temporary,
        serde_json::to_vec(value).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    // On Windows fs::rename fails if the destination file already exists.
    #[cfg(target_os = "windows")]
    if path.exists() {
        fs::remove_file(path).map_err(|e| e.to_string())?;
    }
    fs::rename(temporary, path).map_err(|e| e.to_string())
}

#[cfg(target_os = "macos")]
fn available_space(path: &Path) -> Result<u64, String> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    let mut info = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(path.as_ptr(), info.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let info = unsafe { info.assume_init() };
    Ok(info.f_bavail as u64 * info.f_frsize as u64)
}

#[cfg(target_os = "windows")]
fn available_space(path: &Path) -> Result<u64, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut free_bytes_available: u64 = 0;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free_bytes_available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(free_bytes_available)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn available_space(_: &Path) -> Result<u64, String> {
    Err("unsupported_platform".into())
}

impl TranscribeModels {
    pub fn open(root: PathBuf, engine_dir: PathBuf) -> Result<Self, String> {
        let manager = Self::new(root, engine_dir);
        manager.refresh_storage()?;
        Ok(manager)
    }

    fn new(root: PathBuf, engine_dir: PathBuf) -> Self {
        Self(Arc::new(Service {
            root,
            engine_dir,
            app: None,
            work_gate: Default::default(),
            inner: Mutex::new(Inner::default()),
        }))
    }

    fn refresh_storage(&self) -> Result<(), String> {
        let mut state = self.0.inner.lock().unwrap();
        self.refresh_locked(&mut state)
    }

    fn refresh_locked(&self, state: &mut Inner) -> Result<(), String> {
        if !state.initialized {
            self.prepare_storage(state)?;
        }
        let mut files = HashMap::new();
        for spec in &catalog().models {
            files.insert(spec.id.clone(), self.read_model_files(spec)?);
        }
        state.files = files;
        state.engine_available =
            supported() && self.0.engine_dir.join(main_library_name()).is_file();
        state.initialized = true;
        Ok(())
    }

    fn prepare_storage(&self, state: &mut Inner) -> Result<(), String> {
        let root = &self.0.root;
        fs::create_dir_all(root.join(".downloads")).map_err(|e| e.to_string())?;
        for spec in &catalog().models {
            let backup = root.join(format!(".backup-{}", spec.id));
            if backup.exists() {
                if root.join(&spec.id).exists() {
                    remove_directory(&backup)?;
                } else {
                    fs::rename(&backup, root.join(&spec.id)).map_err(|e| e.to_string())?;
                }
            }
        }
        state.source = match fs::read(root.join("source.json")) {
            Ok(data) => serde_json::from_slice(&data)
                .map_err(|e| format!("Transcribe download preference: {e}"))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => TranscribeSource::default(),
            Err(e) => return Err(e.to_string()),
        };
        Ok(())
    }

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
        let mut manager = Self::new(
            app.path()
                .app_data_dir()
                .map_err(|e| e.to_string())?
                .join("models/transcribe-cpp"),
            engine_dir,
        );
        let service = Arc::get_mut(&mut manager.0).expect("new transcribe model service");
        service.work_gate = app.state::<crate::updater::UpdateService>().work_gate();
        service.app = Some(app.clone());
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
        if !supported() {
            return Err("unsupported_platform".into());
        }
        if !self.0.engine_dir.join(main_library_name()).is_file() {
            return Err("bundled_engine_missing".into());
        }
        Ok(self.0.engine_dir.clone())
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

    fn directory(&self, id: &str) -> PathBuf {
        self.0.root.join(id)
    }

    fn staging(&self, id: &str) -> PathBuf {
        self.0.root.join(".downloads").join(id)
    }

    fn installed(&self, spec: &ModelSpec) -> Result<bool, String> {
        let directory = self.directory(&spec.id);
        let receipt = match fs::read(directory.join("voicex-model.json")) {
            Ok(data) => {
                serde_json::from_slice::<serde_json::Value>(&data).map_err(|e| e.to_string())?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e.to_string()),
        };
        if receipt["id"] != spec.id || receipt["revision"] != spec.revision {
            return Err("Model receipt does not match this application; download again".into());
        }
        for file in &spec.files {
            if metadata_len(&directory.join(&file.name))? != file.bytes {
                return Err("Model files are incomplete; download again".into());
            }
        }
        Ok(true)
    }

    fn read_model_files(&self, spec: &ModelSpec) -> Result<ModelFiles, String> {
        let (installed, error) = match self.installed(spec) {
            Ok(value) => (value, None),
            Err(error) => (false, Some(error)),
        };
        let mut downloaded_bytes = 0;
        for file in &spec.files {
            downloaded_bytes +=
                metadata_len(&self.staging(&spec.id).join(&file.name))?.min(file.bytes);
        }
        Ok(ModelFiles {
            installed,
            error,
            downloaded_bytes,
            installed_bytes: disk_bytes(&self.directory(&spec.id))?,
            partial_bytes: disk_bytes(&self.staging(&spec.id))?,
        })
    }

    fn refresh_model(&self, state: &mut Inner, id: &str) -> Result<(), String> {
        state
            .files
            .insert(id.to_owned(), self.read_model_files(model(id)?)?);
        Ok(())
    }

    pub fn status(&self) -> Result<TranscribeStatus, String> {
        if supported() {
            self.refresh_storage()?;
        }
        Ok(self.snapshot())
    }

    fn snapshot(&self) -> TranscribeStatus {
        let state = self.0.inner.lock().unwrap();
        let mut models = Vec::new();
        for spec in &catalog().models {
            let files = state.files.get(&spec.id).cloned().unwrap_or_default();
            let default_phase = if files.error.is_some() {
                Phase::Error
            } else if files.downloaded_bytes > 0 {
                Phase::Paused
            } else if files.installed {
                Phase::Ready
            } else {
                Phase::Missing
            };
            let (mut phase, error, speed) = state
                .states
                .get(&spec.id)
                .cloned()
                .unwrap_or((default_phase, None, 0));
            if files.error.is_some() && !state.job.as_ref().is_some_and(|job| job.id == spec.id) {
                phase = Phase::Error;
            }
            models.push(ModelStatus {
                id: spec.id.clone(),
                label: spec.label.clone(),
                phase,
                installed: files.installed,
                download_bytes: spec.files.iter().map(|f| f.bytes).sum(),
                downloaded_bytes: files.downloaded_bytes,
                disk_bytes: files.installed_bytes + files.partial_bytes,
                speed_bytes_per_second: speed,
                in_use: state.leases.get(&spec.id).copied().unwrap_or(0) > 0,
                error: error.or(files.error),
            });
        }
        TranscribeStatus {
            supported: supported(),
            platform: std::env::consts::OS,
            architecture: std::env::consts::ARCH,
            engine_available: state.engine_available,
            engine_version: catalog().engine.version.clone(),
            source: state.source,
            models,
        }
    }

    fn emit(&self) {
        if let Some(app) = &self.0.app {
            if let Err(e) = app.emit(EVENT, self.snapshot()) {
                log::warn!("Transcribe model status event failed: {e}");
            }
        }
    }

    fn progress(&self, id: &str, phase: Phase, speed: u64, downloaded: u64) {
        let mut state = self.0.inner.lock().unwrap();
        let files = state.files.entry(id.into()).or_default();
        let added = downloaded.saturating_sub(files.downloaded_bytes);
        files.downloaded_bytes += added;
        files.partial_bytes += added;
        state.states.insert(id.into(), (phase, None, speed));
        drop(state);
        self.emit();
    }

    pub async fn start(
        &self,
        id: &str,
        source: TranscribeSource,
        restart: bool,
    ) -> Result<(), String> {
        self.engine_dir()?;
        let spec = model(id)?;
        let cancel = CancellationToken::new();
        let done = CancellationToken::new();
        {
            let mut state = self.0.inner.lock().unwrap();
            if !state.initialized {
                self.refresh_locked(&mut state)?;
            }
            if state.job.is_some() {
                return Err("download_in_progress".into());
            }
            let total: u64 = spec.files.iter().map(|file| file.bytes).sum();
            let staging_bytes = disk_bytes(&self.staging(id))?;
            if !has_sufficient_space_for_download(
                available_space(&self.0.root)?,
                staging_bytes,
                total,
                restart,
            ) {
                return Err("insufficient_space".into());
            }
            if restart {
                remove_directory(&self.staging(id))?;
            }
            fs::create_dir_all(self.staging(id)).map_err(|e| e.to_string())?;
            self.refresh_model(&mut state, id)?;
            write_json(&self.0.root.join("source.json"), &source)?;
            state.source = source;
            state
                .states
                .insert(id.into(), (Phase::Downloading, None, 0));
            state.job = Some(Job {
                id: id.into(),
                cancel: cancel.clone(),
                done: done.clone(),
            });
        }
        self.emit();
        let manager = self.clone();
        tauri::async_runtime::spawn(async move {
            let result = manager.download(spec, source, &cancel).await;
            {
                let mut state = manager.0.inner.lock().unwrap();
                let result = manager.refresh_locked(&mut state).and(result);
                state.job = None;
                let status = match result {
                    Ok(()) => (Phase::Ready, None, 0),
                    Err(_) if cancel.is_cancelled() => (Phase::Paused, None, 0),
                    Err(error) => {
                        log::warn!("Transcribe model {} download failed: {error}", spec.id);
                        (Phase::Error, Some(error), 0)
                    }
                };
                state.states.insert(spec.id.clone(), status);
            }
            done.cancel();
            manager.emit();
        });
        Ok(())
    }

    pub async fn pause(&self, id: &str) -> Result<(), String> {
        model(id)?;
        let done = {
            let mut state = self.0.inner.lock().unwrap();
            let Some(job) = &state.job else { return Ok(()) };
            if job.id != id {
                return Ok(());
            }
            job.cancel.cancel();
            let done = job.done.clone();
            state.states.insert(id.into(), (Phase::Pausing, None, 0));
            done
        };
        self.emit();
        done.cancelled().await;
        Ok(())
    }

    pub fn remove(&self, id: &str, partial_only: bool) -> Result<(), String> {
        if !supported() {
            return Err("unsupported_platform".into());
        }
        model(id)?;
        let mut state = self.0.inner.lock().unwrap();
        if !state.initialized {
            self.refresh_locked(&mut state)?;
        }
        if state.job.as_ref().is_some_and(|job| job.id == id) {
            return Err("download_in_progress".into());
        }
        if !partial_only && state.leases.get(id).copied().unwrap_or(0) > 0 {
            return Err("model_in_use".into());
        }
        let _work = self.0.work_gate.try_work().ok_or("update_installing")?;
        if !partial_only {
            // Release any memory-mapped GGUF handle before deleting (required on Windows).
            super::transcribe_local_client::evict_model_cache(Some(id));
            remove_directory(&self.directory(id))?;
        }
        remove_directory(&self.staging(id))?;
        state.states.remove(id);
        self.refresh_model(&mut state, id)?;
        drop(state);
        self.emit();
        Ok(())
    }

    pub fn lease(&self, id: &str) -> Result<TranscribeModelLease, String> {
        let spec = model(id)?;
        let primary_file = spec
            .files
            .first()
            .ok_or_else(|| "unknown_model".to_string())?;
        let mut state = self.0.inner.lock().unwrap();
        if !state.initialized {
            self.refresh_locked(&mut state)?;
        }
        if matches!(
            state.states.get(id).map(|s| s.0),
            Some(Phase::WaitingForIdle)
        ) {
            return Err("model_in_use".into());
        }
        if !self.installed(spec)? {
            return Err("model_not_installed".into());
        }
        let files = state.files.entry(id.into()).or_default();
        files.installed = true;
        files.error = None;
        *state.leases.entry(id.into()).or_default() += 1;
        drop(state);
        self.emit();
        Ok(TranscribeModelLease {
            manager: self.clone(),
            id: id.into(),
            model_file: self.directory(id).join(&primary_file.name),
        })
    }

    pub fn check_ready(&self, id: &str) -> Result<(), String> {
        self.engine_dir()?;
        model(id)?;
        let mut state = self.0.inner.lock().unwrap();
        if !state.initialized {
            self.refresh_locked(&mut state)?;
        }
        if matches!(
            state.states.get(id).map(|s| s.0),
            Some(Phase::WaitingForIdle)
        ) {
            return Err("model_in_use".into());
        }
        let files = state.files.get(id).expect("initialized model metadata");
        if let Some(error) = &files.error {
            return Err(error.clone());
        }
        if !files.installed {
            return Err("model_not_installed".into());
        }
        Ok(())
    }

    async fn download(
        &self,
        spec: &ModelSpec,
        source: TranscribeSource,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let client = reqwest_updater_proxy::Client::builder()
            .user_agent("VoiceX-Models")
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| e.to_string())?;
        let mut completed = 0;
        for file in &spec.files {
            let mut last = Instant::now();
            let offset = metadata_len(&self.staging(&spec.id).join(&file.name))?;
            let mut last_bytes = offset;
            super::model_download::download_file(
                &client,
                &source.url(spec, file),
                &self.staging(&spec.id).join(&file.name),
                file,
                cancel,
                |bytes, verifying| {
                    if last.elapsed() >= Duration::from_millis(200) {
                        let speed = if verifying {
                            0
                        } else {
                            ((bytes.saturating_sub(last_bytes)) as f64
                                / last.elapsed().as_secs_f64()) as u64
                        };
                        self.progress(
                            &spec.id,
                            if verifying {
                                Phase::Verifying
                            } else {
                                Phase::Downloading
                            },
                            speed,
                            completed + bytes.max(offset),
                        );
                        last = Instant::now();
                        last_bytes = bytes;
                    }
                },
            )
            .await?;
            completed += file.bytes;
        }
        self.publish_when_idle(spec, cancel).await
    }

    async fn publish_when_idle(
        &self,
        spec: &ModelSpec,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        self.progress(
            &spec.id,
            Phase::WaitingForIdle,
            0,
            spec.files.iter().map(|f| f.bytes).sum(),
        );
        loop {
            if cancel.is_cancelled() {
                return Err("cancelled".into());
            }
            {
                let mut state = self.0.inner.lock().unwrap();
                if state.leases.get(&spec.id).copied().unwrap_or(0) == 0 {
                    if let Some(_work) = self.0.work_gate.try_work() {
                        self.publish(spec)?;
                        self.refresh_model(&mut state, &spec.id)?;
                        return Ok(());
                    }
                }
            }
            tokio::select! {
                _ = cancel.cancelled() => return Err("cancelled".into()),
                _ = tokio::time::sleep(Duration::from_millis(100)) => {}
            }
        }
    }

    fn publish(&self, spec: &ModelSpec) -> Result<(), String> {
        let stage = self.staging(&spec.id);
        write_json(
            &stage.join("voicex-model.json"),
            &serde_json::json!({ "id": spec.id, "revision": spec.revision }),
        )?;
        let destination = self.directory(&spec.id);
        let backup = self.0.root.join(format!(".backup-{}", spec.id));
        if backup.exists() {
            remove_directory(&backup)?;
        }
        if destination.exists() {
            // Unmap any cached handle before replacing the installed model directory.
            super::transcribe_local_client::evict_model_cache(Some(&spec.id));
            fs::rename(&destination, &backup).map_err(|e| e.to_string())?;
        }
        if let Err(error) = fs::rename(&stage, &destination) {
            if backup.exists() {
                fs::rename(&backup, &destination).map_err(|restore| {
                    format!("Install failed: {error}; restoring model also failed: {restore}")
                })?;
            }
            return Err(error.to_string());
        }
        remove_directory(&backup)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let mirror = TranscribeSource::HfMirror.url(spec, file);
        let hf = TranscribeSource::Huggingface.url(spec, file);
        assert!(mirror.starts_with("https://hf-mirror.com/handy-computer/Qwen3-ASR-0.6B-gguf/resolve/"));
        assert!(hf.starts_with("https://huggingface.co/handy-computer/Qwen3-ASR-0.6B-gguf/resolve/"));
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
    fn available_space_succeeds_on_supported_platforms() {
        if supported() {
            let dir = tempfile::tempdir().unwrap();
            assert!(available_space(dir.path()).unwrap() > 0);
        }
    }

    #[test]
    fn restart_download_counts_reclaimable_staging_space() {
        let total = 562 * 1024 * 1024;
        let staging = 400 * 1024 * 1024;
        // 300 MiB free + 400 MiB reclaimed staging = 700 MiB >= 562 + 64 = 626 MiB.
        assert!(has_sufficient_space_for_download(
            300 * 1024 * 1024,
            staging,
            total,
            true
        ));
        // 200 MiB free + 400 MiB reclaimed staging = 600 MiB < 626 MiB.
        assert!(!has_sufficient_space_for_download(
            200 * 1024 * 1024,
            staging,
            total,
            true
        ));
        // Resume needs only (562 - 400) + 64 = 226 MiB free.
        assert!(has_sufficient_space_for_download(
            230 * 1024 * 1024,
            staging,
            total,
            false
        ));
        assert!(!has_sufficient_space_for_download(
            220 * 1024 * 1024,
            staging,
            total,
            false
        ));
    }
}
