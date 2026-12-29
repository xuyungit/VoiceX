//! Shared local ASR model lifecycle. Each engine owns an independent service,
//! state lock, download job and inference leases. Only the updater gate is shared.
use super::model_install::{Installation, write_json};
use super::model_state::ModelState;
use super::model_storage::{ModelFiles, available_space, prepare_download, remove_directory};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Catalog<M> {
    pub engine: Engine,
    pub models: Vec<M>,
}

#[derive(Deserialize)]
pub struct Engine {
    pub version: String,
}

#[derive(Clone, Deserialize)]
pub struct ModelFile {
    pub name: String,
    pub bytes: u64,
    pub sha256: String,
    /// Optional location of these bytes within an immutable remote archive.
    #[serde(skip)]
    pub range: Option<FileRange>,
}

#[derive(Clone)]
pub struct FileRange {
    pub url: String,
    pub start: u64,
    pub total: u64,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Missing,
    Ready,
    Downloading,
    Pausing,
    Paused,
    Verifying,
    WaitingForIdle,
    Error,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelStatus {
    pub id: String,
    pub label: String,
    pub phase: Phase,
    pub installed: bool,
    pub download_bytes: u64,
    pub downloaded_bytes: u64,
    pub disk_bytes: u64,
    pub speed_bytes_per_second: u64,
    pub in_use: bool,
    pub error: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status<S> {
    pub supported: bool,
    pub platform: &'static str,
    pub architecture: &'static str,
    pub engine_available: bool,
    pub engine_version: String,
    pub source: S,
    pub models: Vec<ModelStatus>,
}

pub struct ModelInfo<'a> {
    pub id: &'a str,
    pub label: &'a str,
    pub revision: &'a str,
    pub files: &'a [ModelFile],
}

// Catalogs retain their mirror metadata and platform rules. The lifecycle
// below only needs the common file list and the engine-specific operations.
pub trait LocalModel: Clone + Send + Sync + 'static {
    type Source: Copy + Default + Serialize + DeserializeOwned + Send + Sync + 'static;
    const EVENT: &'static str;
    const PREFERENCE_ERROR: &'static str;

    fn catalog() -> &'static Catalog<Self>;
    fn supported() -> bool;
    fn engine_available(engine: &Path) -> bool;
    fn info(&self) -> ModelInfo<'_>;
    fn required_space(&self) -> u64;
    fn url(&self, source: Self::Source, file: &ModelFile) -> String;
    fn installed_files(&self) -> &[ModelFile] {
        self.info().files
    }
    /// Extracted packages can outlive their archives. This is only a fast
    /// availability check. prepare_install must still verify the contents.
    fn staged_package(&self, _stage: &Path) -> bool {
        false
    }
    fn prepare_install(&self, _stage: &Path, _cancel: &CancellationToken) -> Result<(), String> {
        Ok(())
    }
    fn evict(_id: &str) {}
}

#[derive(Clone)]
pub struct ModelManager<M: LocalModel>(pub(super) Arc<Service<M>>);

pub(super) struct Service<M: LocalModel> {
    root: PathBuf,
    engine: PathBuf,
    bundled: Option<&'static str>,
    notify: Option<Box<dyn Fn(Status<M::Source>) + Send + Sync>>,
    pub work_gate: crate::work_gate::WorkGate,
    pub inner: Mutex<ModelState<M::Source>>,
}

pub(crate) struct LeaseGuard<M: LocalModel> {
    manager: ModelManager<M>,
    id: &'static str,
}

impl<M: LocalModel> Drop for LeaseGuard<M> {
    fn drop(&mut self) {
        let mut state = self.manager.0.inner.lock().unwrap();
        // Inference may have created a sidecar cache beside the weights.
        if let Err(error) = self.manager.refresh_model(&mut state, self.id) {
            log::warn!("Cannot refresh local model after recognition: {error}");
            state.files.entry(self.id.into()).or_default().error = Some(error);
        }
        *state.leases.get_mut(self.id).expect("active model lease") -= 1;
        drop(state);
        self.manager.emit();
    }
}

impl<M: LocalModel> LeaseGuard<M> {
    pub(crate) fn mark_corrupt(&self) -> Result<(), String> {
        // The lease prevents replacement/removal until Drop refreshes status.
        self.manager
            .installation(ModelManager::<M>::model(self.id)?)
            .mark_corrupt()
    }
}

impl<M: LocalModel> ModelManager<M> {
    pub(super) fn default_model() -> String {
        M::catalog()
            .models
            .first()
            .expect("bundled model catalog is not empty")
            .info()
            .id
            .to_owned()
    }

    pub(crate) fn model(id: &str) -> Result<&'static M, String> {
        M::catalog()
            .models
            .iter()
            .find(|spec| spec.info().id == id)
            .ok_or_else(|| "unknown_model".into())
    }

    pub fn with_events(
        root: PathBuf,
        engine: PathBuf,
        gate: crate::work_gate::WorkGate,
        bundled: Option<&'static M>,
        notify: impl Fn(Status<M::Source>) + Send + Sync + 'static,
    ) -> Self {
        let mut manager = Self::new(root, engine);
        let service = Arc::get_mut(&mut manager.0).expect("new model service");
        service.work_gate = gate;
        service.notify = Some(Box::new(notify));
        // Bundled files are read-only. A missing bundle leaves normal managed installs available.
        if let Some(spec) = bundled {
            let info = spec.info();
            if info.files.iter().all(|f| {
                service
                    .engine
                    .join(&f.name)
                    .metadata()
                    .is_ok_and(|m| m.is_file() && m.len() == f.bytes)
            }) {
                service.bundled = Some(info.id);
            }
        }
        manager
    }

    pub fn bundled(&self, id: &str) -> bool {
        self.0.bundled == Some(id)
    }

    fn initialized(&self) -> Result<MutexGuard<'_, ModelState<M::Source>>, String> {
        let mut state = self.0.inner.lock().unwrap();
        if !state.initialized {
            self.refresh_locked(&mut state)?;
        }
        Ok(state)
    }

    pub fn open(root: PathBuf, engine: PathBuf) -> Result<Self, String> {
        let manager = Self::new(root, engine);
        manager.refresh_storage()?;
        Ok(manager)
    }

    // App setup only constructs the service. Optional local-ASR storage is
    // opened on first use, so a broken model folder cannot block cloud ASR.
    pub(super) fn new(root: PathBuf, engine: PathBuf) -> Self {
        Self(Arc::new(Service {
            root,
            engine,
            bundled: None,
            notify: None,
            work_gate: Default::default(),
            inner: Mutex::new(ModelState::default()),
        }))
    }

    pub(super) fn refresh_storage(&self) -> Result<(), String> {
        let mut state = self.0.inner.lock().unwrap();
        self.refresh_locked(&mut state)
    }

    fn refresh_locked(&self, state: &mut ModelState<M::Source>) -> Result<(), String> {
        if !state.initialized {
            self.prepare_storage(state)?;
        }
        let mut files = HashMap::new();
        for spec in &M::catalog().models {
            files.insert(spec.info().id.to_owned(), self.read_model_files(spec)?);
        }
        state.files = files;
        state.engine_available = M::supported() && M::engine_available(&self.0.engine);
        state.initialized = true;
        Ok(())
    }

    fn prepare_storage(&self, state: &mut ModelState<M::Source>) -> Result<(), String> {
        let root = &self.0.root;
        fs::create_dir_all(root.join(".downloads")).map_err(|e| e.to_string())?;
        // Recover an interrupted directory replacement before admitting reads.
        for spec in &M::catalog().models {
            self.installation(spec).recover()?;
        }
        state.source = match fs::read(root.join("source.json")) {
            Ok(data) => serde_json::from_slice(&data)
                .map_err(|e| format!("{}: {e}", M::PREFERENCE_ERROR))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => M::Source::default(),
            Err(e) => return Err(e.to_string()),
        };
        Ok(())
    }

    pub(crate) fn checked_engine(&self) -> Result<&Path, String> {
        if !M::supported() {
            return Err("unsupported_platform".into());
        }
        if !M::engine_available(&self.0.engine) {
            return Err("bundled_engine_missing".into());
        }
        Ok(&self.0.engine)
    }

    pub fn directory(&self, id: &str) -> PathBuf {
        self.0.root.join(id)
    }

    pub fn staging(&self, id: &str) -> PathBuf {
        self.0.root.join(".downloads").join(id)
    }

    fn installation<'a>(&'a self, spec: &'a M) -> Installation<'a> {
        let files = spec.installed_files();
        let spec = spec.info();
        Installation {
            root: &self.0.root,
            id: spec.id,
            revision: spec.revision,
            files,
        }
    }

    pub(super) fn installed(&self, spec: &M) -> Result<bool, String> {
        if self.bundled(spec.info().id) {
            return Ok(true);
        }
        self.installation(spec).installed()
    }

    fn read_model_files(&self, spec: &M) -> Result<ModelFiles, String> {
        let info = spec.info();
        let stage = self.staging(info.id);
        let mut files = ModelFiles::read(
            &self.directory(info.id),
            &stage,
            info.files,
            self.installed(spec),
        )?;
        if spec.staged_package(&stage) {
            files.downloaded_bytes = info.files.iter().map(|f| f.bytes).sum();
        }
        Ok(files)
    }

    fn refresh_model(&self, state: &mut ModelState<M::Source>, id: &str) -> Result<(), String> {
        state
            .files
            .insert(id.to_owned(), self.read_model_files(Self::model(id)?)?);
        Ok(())
    }

    pub fn status(&self) -> Result<Status<M::Source>, String> {
        // Unsupported platforms expose the platform notice without touching
        // a model directory. Explicit UI refreshes re-read disk metadata.
        if M::supported() {
            self.refresh_storage()?;
        }
        Ok(self.snapshot())
    }

    /// Reuse the downloaded file inventory until the next installation or removal.
    pub fn cached_status(&self) -> Result<Status<M::Source>, String> {
        if M::supported() {
            drop(self.initialized()?);
        }
        Ok(self.snapshot())
    }

    pub(super) fn snapshot(&self) -> Status<M::Source> {
        let state = self.0.inner.lock().unwrap();
        let models = M::catalog()
            .models
            .iter()
            .map(|spec| {
                let info = spec.info();
                state.status(info.id, info.label, info.files)
            })
            .collect();
        Status {
            supported: M::supported(),
            platform: std::env::consts::OS,
            architecture: std::env::consts::ARCH,
            engine_available: state.engine_available,
            engine_version: M::catalog().engine.version.clone(),
            source: state.source,
            models,
        }
    }

    fn emit(&self) {
        if let Some(notify) = &self.0.notify {
            notify(self.snapshot());
        }
    }

    pub(super) fn progress(&self, id: &str, phase: Phase, speed: u64, downloaded: u64) {
        let mut state = self.0.inner.lock().unwrap();
        state.progress(id, phase, speed, downloaded);
        drop(state);
        self.emit();
    }

    pub async fn start(&self, id: &str, source: M::Source, restart: bool) -> Result<(), String> {
        let (spec, cancel) = self.begin(id, source, restart)?;
        let manager = self.clone();
        super::spawn(async move {
            let _ = manager.run_download(spec, source, cancel).await;
        });
        Ok(())
    }

    /// Sequential package installs must stop on a pause or verification error.
    pub(crate) async fn install(
        &self,
        id: &str,
        source: M::Source,
        restart: bool,
    ) -> Result<(), String> {
        let (spec, cancel) = self.begin(id, source, restart)?;
        self.run_download(spec, source, cancel).await
    }

    fn begin(
        &self,
        id: &str,
        source: M::Source,
        restart: bool,
    ) -> Result<(&'static M, CancellationToken), String> {
        if self.bundled(id) {
            return Err("bundled_model".into());
        }
        self.checked_engine()?;
        let spec = Self::model(id)?;
        let started = {
            let mut state = self.initialized()?;
            state.begin_download(id, source, |state| {
                let stage = self.staging(id);
                let prepared = prepare_download(
                    &stage,
                    spec.info().files,
                    if !restart && spec.staged_package(&stage) {
                        0
                    } else {
                        spec.required_space()
                    },
                    restart,
                    || available_space(&self.0.root),
                );
                if prepared.is_ok() || restart {
                    self.refresh_model(state, id)?;
                    if restart && state.files[id].downloaded_bytes == 0 {
                        state.clear_status(id);
                    }
                }
                prepared?;
                write_json(&self.0.root.join("source.json"), &source)
            })
        };
        // A restart can clear partial files even if too little space was freed.
        if started.is_ok() || restart {
            self.emit();
        }
        Ok((spec, started?))
    }

    async fn run_download(
        &self,
        spec: &'static M,
        source: M::Source,
        cancel: CancellationToken,
    ) -> Result<(), String> {
        let result = self.download(spec, source, &cancel).await;
        let result = {
            let mut state = self.0.inner.lock().unwrap();
            let result = self.refresh_locked(&mut state).and(result);
            state.finish_download(result.clone());
            result
        };
        self.emit();
        result
    }

    pub async fn pause(&self, id: &str) -> Result<(), String> {
        Self::model(id)?;
        let Some(done) = self.0.inner.lock().unwrap().pause(id) else {
            return Ok(());
        };
        self.emit();
        done.cancelled().await;
        Ok(())
    }

    pub fn remove(&self, id: &str, partial_only: bool) -> Result<(), String> {
        if self.bundled(id) {
            return Err("bundled_model".into());
        }
        if !M::supported() {
            return Err("unsupported_platform".into());
        }
        let spec = Self::model(id)?;
        let mut state = self.initialized()?;
        if state.downloading(id) {
            return Err("download_in_progress".into());
        }
        if !partial_only && state.leases.get(id).copied().unwrap_or(0) > 0 {
            return Err("model_in_use".into());
        }
        let _work = self.0.work_gate.try_work().ok_or("update_installing")?;
        if !partial_only {
            // GGUF can still be memory-mapped after the last lease (Windows).
            M::evict(id);
            self.installation(spec).remove()?;
        }
        remove_directory(&self.staging(id))?;
        state.clear_status(id);
        self.refresh_model(&mut state, id)?;
        drop(state);
        self.emit();
        Ok(())
    }

    pub(crate) fn acquire(&self, spec: &'static M) -> Result<LeaseGuard<M>, String> {
        let id = spec.info().id;
        let mut state = self.initialized()?;
        if state.waiting_for_idle(id) {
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
        Ok(LeaseGuard {
            manager: self.clone(),
            id,
        })
    }

    /// Preflight uses cached metadata without taking an inference lease or
    /// emitting UI events. The actual lease revalidates the selected files.
    pub fn check_ready(&self, id: &str) -> Result<(), String> {
        self.checked_engine()?;
        Self::model(id)?;
        let state = self.initialized()?;
        if state.waiting_for_idle(id) {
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
        spec: &M,
        source: M::Source,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let info = spec.info();
        let stage = self.staging(info.id);
        if !spec.staged_package(&stage) {
            super::model_download::download_files(
                &stage,
                info.files,
                |file| spec.url(source, file),
                cancel,
                |phase, speed, bytes| self.progress(info.id, phase, speed, bytes),
            )
            .await?;
        }
        self.progress(
            info.id,
            Phase::Verifying,
            0,
            info.files.iter().map(|f| f.bytes).sum(),
        );
        let model = spec.clone();
        let token = cancel.clone();
        tokio::task::spawn_blocking(move || model.prepare_install(&stage, &token))
            .await
            .map_err(|e| e.to_string())??;
        self.publish_when_idle(spec, cancel).await
    }

    pub(super) async fn publish_when_idle(
        &self,
        spec: &M,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let info = spec.info();
        self.progress(
            info.id,
            Phase::WaitingForIdle,
            0,
            info.files.iter().map(|f| f.bytes).sum(),
        );
        loop {
            {
                let mut state = self.0.inner.lock().unwrap();
                // A pause can arrive while waiting for the manager lock.
                if cancel.is_cancelled() {
                    return Err("cancelled".into());
                }
                if state.leases.get(info.id).copied().unwrap_or(0) == 0 {
                    // If installation fails, its permit is released and this
                    // loop publishes the already verified files without hashing
                    // or downloading them again. Success restarts the process.
                    if let Some(_work) = self.0.work_gate.try_work() {
                        self.publish(spec)?;
                        self.refresh_model(&mut state, info.id)?;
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

    pub fn publish(&self, spec: &M) -> Result<(), String> {
        self.installation(spec).publish(|| M::evict(spec.info().id))
    }
}
