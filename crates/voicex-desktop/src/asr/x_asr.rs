//! One streaming transducer and its platform-specific runtime form one install.
//! Neither library is linked at build time or loaded on the settings path.
mod hotwords;
mod native;
use super::{
    AsrError, AsrEvent,
    model_manager::{Catalog, Engine, LocalModel, ModelFile, ModelInfo, ModelManager},
};
use ring::digest;
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
    sync::{Mutex, OnceLock},
    time::Instant,
};
use tokio::sync::mpsc::Receiver;
use tokio_util::sync::CancellationToken;

pub const ID: &str = "x-asr-160ms-zh-en-punct-int8";
pub const LABEL: &str = "X-ASR · 160 ms · INT8";
pub const THREADS: &[u8] = &[1, 2, 4];
pub const PATHS: &[u8] = &[2, 4, 8];
pub const HOTWORD_SCORES: &[f32] = &[1., 1.5, 2.5, 3., 5.];
pub const CORRUPT_MESSAGE: &str = "X-ASR 文件校验失败，请在语音识别设置中重新下载。";
pub type Models = ModelManager<Spec>;
static GLOBAL: OnceLock<Models> = OnceLock::new();

pub fn validate_options(threads: u8, paths: u8, score: f32) -> Result<(), &'static str> {
    if !THREADS.contains(&threads) {
        return Err("CPU 线程数");
    }
    if !PATHS.contains(&paths) {
        return Err("解码候选数");
    }
    if !HOTWORD_SCORES.contains(&score) {
        return Err("词典增强强度");
    }
    Ok(())
}

pub fn supported() -> bool {
    cfg!(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64")
    ))
}

#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Github;

#[derive(Deserialize)]
struct Package {
    archive: ModelFile,
    files: Vec<ModelFile>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    version: String,
    revision: String,
    model: Package,
    macos_arm64: Package,
    windows_x64: Package,
}

#[derive(Clone)]
pub struct Spec {
    revision: String,
    archives: [ModelFile; 2],
    files: Vec<ModelFile>,
}

impl LocalModel for Spec {
    type Source = Github;
    const EVENT: &'static str = "x-asr:updated";
    const PREFERENCE_ERROR: &'static str = "X-ASR download preference";

    fn catalog() -> &'static Catalog<Self> {
        static CATALOG: OnceLock<Catalog<Spec>> = OnceLock::new();
        CATALOG.get_or_init(|| {
            let m: Manifest =
                serde_json::from_str(include_str!("../../../../assets/config/asr/x_asr.json"))
                    .expect("X-ASR manifest");
            let runtime = if cfg!(windows) {
                m.windows_x64
            } else {
                m.macos_arm64
            };
            let mut files = m.model.files;
            files.extend(runtime.files);
            Catalog {
                engine: Engine { version: m.version },
                models: vec![Spec {
                    revision: m.revision,
                    archives: [m.model.archive, runtime.archive],
                    files,
                }],
            }
        })
    }
    fn supported() -> bool {
        supported()
    }
    fn engine_available(_: &Path) -> bool {
        // No prerequisite bundled engine. Both libraries are receipt-checked.
        supported()
    }
    fn info(&self) -> ModelInfo<'_> {
        ModelInfo {
            id: ID,
            label: LABEL,
            revision: &self.revision,
            files: &self.archives,
        }
    }
    fn installed_files(&self) -> &[ModelFile] {
        &self.files
    }
    fn staged_package(&self, stage: &Path) -> bool {
        self.files.iter().all(|f| {
            stage
                .join(&f.name)
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() == f.bytes)
        })
    }
    fn required_space(&self) -> u64 {
        self.archives
            .iter()
            .chain(&self.files)
            .map(|f| f.bytes)
            .sum()
    }
    fn url(&self, _: Github, file: &ModelFile) -> String {
        let tag = if file.name == self.archives[0].name {
            "asr-models".into()
        } else {
            format!("v{}", Self::catalog().engine.version)
        };
        format!(
            "https://github.com/k2-fsa/sherpa-onnx/releases/download/{tag}/{}",
            file.name
        )
    }
    fn prepare_install(&self, stage: &Path, cancel: &CancellationToken) -> Result<(), String> {
        if self.staged_package(stage) {
            self.verify_files(stage, cancel)
        } else {
            self.unpack(stage, cancel)
        }
        .map_err(|e| {
            if e.kind() == io::ErrorKind::InvalidData {
                super::model_download::corrupt(e)
            } else {
                e.to_string()
            }
        })?;
        // A previous interruption may have removed just one archive.
        for archive in &self.archives {
            if let Err(e) = std::fs::remove_file(stage.join(&archive.name))
                && e.kind() != io::ErrorKind::NotFound
            {
                return Err(e.to_string());
            }
        }
        Ok(())
    }
    fn evict(_: &str) {
        // Wait for any in-flight destructor before replacing Windows DLLs.
        let _unload = UNLOAD.lock().unwrap();
        let idle = CACHE.lock().unwrap().take();
        drop(idle);
    }
}

// Use the same accelerated SHA-256 during extraction and each cold start.
// The caller only publishes the temporary file after verification succeeds.
fn copy_verified(
    spec: &ModelFile,
    mut input: impl Read,
    mut output: impl Write,
    cancel: &CancellationToken,
) -> io::Result<()> {
    let mut hash = digest::Context::new(&digest::SHA256);
    let mut buffer = vec![0; 256 * 1024];
    let mut bytes = 0;
    loop {
        if cancel.is_cancelled() {
            return Err(io::Error::other("cancelled"));
        }
        let n = input.read(&mut buffer).map_err(archive_error)?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        hash.update(&buffer[..n]);
        output.write_all(&buffer[..n])?;
    }
    if bytes != spec.bytes || hex::encode(hash.finish()) != spec.sha256 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{}: SHA-256 mismatch", spec.name),
        ));
    }
    Ok(())
}

// tar reports malformed headers as Other, bzip2 reports invalid streams as
// InvalidInput or UnexpectedEof. Preserve actual filesystem errors.
fn archive_error(error: io::Error) -> io::Error {
    if error.raw_os_error().is_none()
        && matches!(
            error.kind(),
            io::ErrorKind::Other | io::ErrorKind::InvalidInput | io::ErrorKind::UnexpectedEof
        )
    {
        io::Error::new(io::ErrorKind::InvalidData, error)
    } else {
        error
    }
}

impl Spec {
    fn verify_files(&self, dir: &Path, cancel: &CancellationToken) -> io::Result<()> {
        for file in &self.files {
            let path = dir.join(&file.name);
            if !path.symlink_metadata()?.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{}: expected a regular file", file.name),
                ));
            }
            copy_verified(file, File::open(path)?, io::sink(), cancel)?;
        }
        Ok(())
    }

    // Never unpack archive paths, links, executables or ancillary samples.
    fn unpack(&self, stage: &Path, cancel: &CancellationToken) -> io::Result<()> {
        let mut pending: Vec<_> = self.files.iter().collect();
        for archive in &self.archives {
            let file = File::open(stage.join(&archive.name))?;
            let mut tar = tar::Archive::new(bzip2::read::BzDecoder::new(io::BufReader::new(file)));
            for entry in tar.entries()? {
                if cancel.is_cancelled() {
                    return Err(io::Error::other("cancelled"));
                }
                let entry = entry.map_err(archive_error)?;
                if !entry.header().entry_type().is_file() {
                    continue;
                }
                let path = entry.path().map_err(archive_error)?;
                let Some(index) = pending
                    .iter()
                    .position(|spec| path.file_name() == Some(spec.name.as_ref()))
                else {
                    continue;
                };
                let spec = pending.swap_remove(index);
                if entry.size() != spec.bytes {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("{}: unexpected size", spec.name),
                    ));
                }
                let mut output = tempfile::NamedTempFile::new_in(stage)?;
                copy_verified(spec, entry, &mut output, cancel)?;
                output.persist(stage.join(&spec.name))?;
            }
        }
        if !pending.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Incomplete X-ASR package",
            ));
        }
        Ok(())
    }
}

impl Models {
    pub fn install_global(self) -> Result<(), String> {
        GLOBAL
            .set(self)
            .map_err(|_| "X-ASR already initialized".into())
    }
    pub fn global() -> Result<&'static Self, String> {
        GLOBAL.get().ok_or_else(|| "X-ASR is unavailable".into())
    }
}

pub fn check_ready() -> Result<(), String> {
    if !supported() {
        return Err("unsupported_platform".into());
    }
    Models::global()?.check_ready(ID)
}

pub fn message(error: &str) -> String {
    match error {
        "unsupported_platform" => "X-ASR 仅支持 Apple Silicon Mac 和 Windows x64。".into(),
        "model_not_installed" => "请先在语音识别设置中下载 X-ASR 模型和引擎。".into(),
        "model_in_use" => "X-ASR 正在更新，请稍后重试。".into(),
        "model_corrupt" => CORRUPT_MESSAGE.into(),
        _ => format!("X-ASR 加载失败，请检查本地模型或重新下载。({error})"),
    }
}

// Reuse weights across consecutive dictations, never a hypothesis or audio state.
struct Cache<T> {
    // None when the user switches away. Zero keeps weights until eviction.
    minutes: Option<u16>,
    idle: Option<(Instant, T)>,
    timer: Option<tokio_util::sync::DropGuard>,
}
static CACHE: Mutex<Cache<native::Recognizer>> = Mutex::new(Cache {
    minutes: None,
    idle: None,
    timer: None,
});
// Only native workers and synchronous eviction wait on a pending unload.
// Never hold CACHE while destroying a recognizer or unloading its libraries.
static UNLOAD: Mutex<()> = Mutex::new(());
// Serialize whole sessions, including the interval between taking the idle
// recognizer and putting it back. Waiters don't occupy blocking threads.
static SESSION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

impl<T> Cache<T> {
    fn deadline(&self) -> Option<Instant> {
        let (since, _) = self.idle.as_ref()?;
        super::idle_deadline(*since, self.minutes)
    }

    fn take(&mut self) -> Option<T> {
        self.timer = None;
        self.idle.take().map(|(_, recognizer)| recognizer)
    }

    fn expire(&mut self, now: Instant) -> Option<T> {
        if now >= self.deadline()? {
            return self.take();
        }
        None
    }

    fn reschedule(&mut self) {
        self.timer = self
            .deadline()
            .map(|at| super::idle_timer(at, try_unload_idle));
    }
}

fn try_unload_idle() {
    let _unload = UNLOAD.lock().unwrap();
    let expired = CACHE.lock().unwrap().expire(Instant::now());
    drop(expired);
}

/// Only the persisted provider selection owns retention. A one-off history
/// transcription must not opt the application back into keeping weights.
pub fn set_retention(minutes: Option<u16>) {
    let mut cache = CACHE.lock().unwrap();
    if cache.minutes != minutes {
        cache.minutes = minutes;
        cache.reschedule();
    }
}

pub(super) async fn stream(
    config: super::AsrConfig,
    rate: u32,
    channels: u16,
    mut rx: Receiver<Vec<u8>>,
    cancel: CancellationToken,
    on_event: impl Fn(AsrEvent) + Send + 'static,
) -> Result<(), AsrError> {
    if channels != 1 || rate == 0 {
        return Err(AsrError::ProtocolError("X-ASR requires mono PCM".into()));
    }
    let options = native::Options {
        threads: config.x_asr_threads,
        paths: config.x_asr_paths,
    };
    let score = config.x_asr_hotword_score;
    validate_options(options.threads, options.paths, score).map_err(|field| {
        AsrError::ProtocolError(format!("Invalid configuration: X-ASR {field}"))
    })?;
    let words = config.hotwords;
    let token = cancel.child_token();
    let _guard = token.clone().drop_guard();
    let session = tokio::select! {
        biased;
        _ = token.cancelled() => return Ok(()),
        guard = SESSION.lock() => guard,
    };
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        // A cancelled future can return before the native call. The worker
        // retains exclusive ownership until it actually exits.
        let _session = session;
        if token.is_cancelled() {
            return Ok(());
        }
        let manager = Models::global()?;
        let spec = Models::model(ID)?;
        let lease = manager.acquire(spec)?;
        let cached = {
            let _unload = UNLOAD.lock().unwrap();
            CACHE.lock().unwrap().take()
        };
        let mut recognizer = match cached.filter(|r| r.options == options) {
            Some(recognizer) => recognizer,
            None => {
                let dir = manager.directory(ID);
                let verification = spec.verify_files(&dir, &token);
                if token.is_cancelled() {
                    return Ok(());
                }
                if let Err(error) = verification {
                    if error.kind() == io::ErrorKind::InvalidData {
                        log::warn!("X-ASR: {error}");
                        lease.mark_corrupt()?;
                        return Err("model_corrupt".into());
                    }
                    return Err(error.to_string());
                }
                native::Recognizer::load(&dir, options)?
            }
        };
        if !token.is_cancelled() {
            let mut stream = recognizer.start(&words, score)?;
            let mut last = String::new();
            let runtime = tokio::runtime::Handle::current();
            loop {
                let frame = runtime.block_on(async {
                    tokio::select! {
                        biased;
                        _ = token.cancelled() => None,
                        frame = rx.recv() => frame,
                    }
                });
                if token.is_cancelled() {
                    break;
                }
                let Some(frame) = frame else {
                    let text = stream.finish()?;
                    if !token.is_cancelled() && !text.is_empty() {
                        on_event(AsrEvent::committed(text));
                    }
                    break;
                };
                let samples = super::pcm::resampled_pcm16(&frame, rate, 16000)
                    .map(|s| s as f32 / 32768.)
                    .collect::<Vec<_>>();
                if let Some(text) = stream.accept(&samples)?
                    && !token.is_cancelled()
                    && text != last
                {
                    last.clone_from(&text);
                    on_event(AsrEvent::interim(text, 0));
                }
            }
        }
        let mut cache = CACHE.lock().unwrap();
        if cache.minutes.is_some() {
            cache.idle = Some((Instant::now(), recognizer));
            cache.reschedule();
        }
        Ok(())
    })
    .await
    .map_err(|e| AsrError::ConnectionFailed(e.to_string()))?
    .map_err(AsrError::ConnectionFailed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_verifies_extracted_files_even_when_archives_are_gone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tokens.txt");
        let mut spec = Spec::catalog().models[0].clone();
        spec.files = vec![ModelFile {
            name: "tokens.txt".into(),
            bytes: 3,
            sha256: hex::encode(digest::digest(&digest::SHA256, b"abc")),
        }];
        let cancel = CancellationToken::new();
        assert!(!spec.staged_package(dir.path()));
        std::fs::write(&path, b"bad").unwrap();
        assert!(spec.staged_package(dir.path()));
        assert_eq!(
            spec.prepare_install(dir.path(), &cancel).unwrap_err(),
            "staged_model_corrupt"
        );
        std::fs::write(path, b"abc").unwrap();
        spec.prepare_install(dir.path(), &cancel).unwrap();
    }

    #[test]
    fn broken_archives_require_restart_but_cancellation_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let spec = &Spec::catalog().models[0];
        let cancel = CancellationToken::new();
        let prepare = || spec.prepare_install(dir.path(), &cancel).unwrap_err();
        let archive = dir.path().join(&spec.archives[0].name);
        for bytes in [b"BZh9".as_slice(), b"invalid"] {
            std::fs::write(&archive, bytes).unwrap();
            assert_eq!(prepare(), "staged_model_corrupt");
        }
        for file in &spec.archives {
            let writer = bzip2::write::BzEncoder::new(
                File::create(dir.path().join(&file.name)).unwrap(),
                bzip2::Compression::fast(),
            );
            let mut tar = tar::Builder::new(writer);
            let mut header = tar::Header::new_gnu();
            header.set_size(1);
            tar.append_data(&mut header, "tokens.txt", &b"x"[..])
                .unwrap();
            tar.into_inner().unwrap().finish().unwrap();
        }
        assert_eq!(prepare(), "staged_model_corrupt");
        let mut missing = spec.clone();
        missing.files.retain(|f| f.name != "tokens.txt");
        assert_eq!(
            missing.prepare_install(dir.path(), &cancel).unwrap_err(),
            "staged_model_corrupt"
        );
        cancel.cancel();
        assert_eq!(prepare(), "cancelled");
    }

    #[tokio::test]
    async fn waiting_stream_can_cancel_before_the_current_session_finishes() {
        let _busy = SESSION.lock().await;
        let (_tx, rx) = tokio::sync::mpsc::channel(1);
        let cancel = CancellationToken::new();
        let waiting = stream(
            Default::default(),
            16000,
            1,
            rx,
            cancel.clone(),
            |_| panic!(),
        );
        tokio::pin!(waiting);
        assert!(futures_util::poll!(&mut waiting).is_pending());
        cancel.cancel();
        assert!(matches!(
            futures_util::poll!(&mut waiting),
            std::task::Poll::Ready(Ok(()))
        ));
    }

    #[test]
    fn package_verification_rejects_same_size_changes_and_interrupted_reads() {
        let spec = ModelFile {
            name: "tokens.txt".into(),
            bytes: 3,
            sha256: hex::encode(digest::digest(&digest::SHA256, b"abc")),
        };
        let cancel = CancellationToken::new();
        let mut output = Vec::new();
        copy_verified(&spec, &b"abc"[..], &mut output, &cancel).unwrap();
        assert_eq!(output, b"abc");
        assert!(copy_verified(&spec, &b"abd"[..], io::sink(), &cancel).is_err());
        cancel.cancel();
        assert!(copy_verified(&spec, &b"abc"[..], io::sink(), &cancel).is_err());
    }

    #[test]
    fn idle_policy_uses_last_finish_and_ignores_stale_timers() {
        let now = Instant::now();
        let after = |minutes: u64| now + std::time::Duration::from_secs(minutes * 60);
        let mut cache = Cache {
            minutes: Some(5),
            idle: Some((now, ())),
            timer: None,
        };
        assert_eq!(cache.deadline(), Some(after(5)));
        cache.idle = Some((after(3), ()));
        assert_eq!(cache.expire(after(5)), None);
        assert!(cache.idle.is_some());
        cache.minutes = Some(60);
        assert_eq!(cache.expire(after(33)), None);
        assert_eq!(cache.deadline(), Some(after(63)));
        cache.minutes = Some(0);
        assert_eq!(cache.expire(after(63)), None);
        cache.minutes = Some(30);
        assert_eq!(cache.expire(after(63)), Some(()));
        assert!(cache.idle.is_none());
        cache.idle = Some((now, ()));
        cache.minutes = None;
        assert_eq!(cache.expire(now), Some(()));
        assert!(cache.idle.is_none());
    }
}
