//! Cross-platform local ASR client backed by the bundled `transcribe.cpp` C ABI library.
//!
//! Loads `transcribe.dll` (Windows) or `libtranscribe.dylib` (macOS) once via
//! `libloading`, validates ABI struct sizes against the loaded library, runs bundled
//! Silero VAD v6.2 to filter out non-speech background noise before ASR inference, and
//! supports background prewarming during recording with automatic idle unloading.
//!
//! Key platform and quality guards (validated on macOS and Windows):
//! - Windows always selects strict `CPU` backend (4 threads max) so broken integrated
//!   GPU Vulkan drivers cannot produce garbled transcripts.
//! - Apple Silicon Mac uses `Metal` GPU acceleration.
//! - Silero VAD v6.2 (CPU, 1 thread, ~1.2 MB) gates inference so silence and steady
//!   room/fan background noise do not trigger Qwen3-ASR hotword hallucinations.
//! - Background prewarm loads the runtime and model while the user is speaking, then
//!   unloads automatically after 60 s of inactivity (and immediately on model delete/replace).

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_double, c_float, c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use libloading::Library;
use tokio_util::sync::CancellationToken;

use super::audio_utils::resample_to_16k;
use super::config::AsrConfig;
use super::protocol::AsrError;
use super::transcribe_models::{self, TranscribeModels};

/// Cap custom vocabulary terms so a large user dictionary cannot crowd out audio context.
const MAX_VOCAB_HOTWORDS: usize = 60;

/// Maximum CPU thread count on x86_64 CPU backends. Keeping it at 4 avoids spilling
/// onto E-cores on hybrid Intel CPUs where 8 threads is measurably slower.
const CPU_MAX_THREADS: c_int = 4;

/// Automatically release the cached ASR model after this much idle time once no
/// recording session or transcription holds it.
const IDLE_UNLOAD_DELAY: Duration = Duration::from_secs(60);

/// Target maximum speech chunk duration (25 s at 16 kHz) when grouping Silero VAD
/// segments. Short dictations stay a single inference call; long recordings split
/// at natural pauses so cancellation stops promptly between chunks and Qwen3-ASR
/// stays well within its decoder context cap.
const MAX_CHUNK_SAMPLES: usize = 25 * 16_000;
const MAX_SINGLE_SEGMENT_SAMPLES: usize = 30 * 16_000;

/// Silero VAD tuning for push-to-talk dictation:
/// - `threshold = 0.35`: sensitive enough for quiet short utterances while rejecting
///   steady fan/AC/mic background hiss (which stays near 0.00-0.08).
/// - `min_speech_ms = 120`: catches short single-syllable words ("好", "OK") while
///   ignoring brief key clicks.
/// - `speech_pad_ms = 200`: keeps generous context around speech edges when trimming.
const VAD_THRESHOLD: c_double = 0.35;
const VAD_MIN_SPEECH_MS: i32 = 120;
const VAD_MIN_SILENCE_MS: i32 = 100;
const VAD_SPEECH_PAD_MS: i32 = 200;

// `transcribe_backend_request` enum values from transcribe.h v0.6.0.
const TRANSCRIBE_BACKEND_CPU: c_int = 1;
const TRANSCRIBE_BACKEND_METAL: c_int = 2;

// `transcribe_status` enum value from transcribe.h v0.6.0.
const TRANSCRIBE_ERR_ABORTED: c_int = 13;

pub(crate) const CANCELLED_MESSAGE: &str = "转录已取消";

// `transcribe_abi_struct` enum values from transcribe.h v0.6.0.
const TRANSCRIBE_ABI_MODEL_LOAD_PARAMS: c_int = 0;
const TRANSCRIBE_ABI_SESSION_PARAMS: c_int = 1;
const TRANSCRIBE_ABI_RUN_PARAMS: c_int = 2;
const TRANSCRIBE_ABI_VAD_SESSION_PARAMS: c_int = 25;
const TRANSCRIBE_ABI_VAD_PARAMS: c_int = 26;
const TRANSCRIBE_ABI_VAD_RESULT: c_int = 27;
const TRANSCRIBE_ABI_VAD_SEGMENT: c_int = 28;

#[repr(C)]
struct TranscribeModelLoadParams {
    struct_size: u64,
    backend: c_int,
    device: *mut c_void,
    no_mmap: bool,
    metadata_only: bool,
}

#[repr(C)]
struct TranscribeSessionParams {
    struct_size: u64,
    n_threads: c_int,
    kv_type: c_int,
    n_ctx: i32,
}

#[repr(C)]
struct TranscribeRunParams {
    struct_size: u64,
    task: c_int,
    timestamps: c_int,
    pnc: c_int,
    itn: c_int,
    diarize: c_int,
    language: *const c_char,
    target_language: *const c_char,
    keep_special_tags: bool,
    family: *const c_void,
    spec_k_drafts: i32,
    vocabulary: *const *const c_char,
    n_vocabulary: i32,
    prompt: *const c_char,
    prefix: *const c_char,
    transcript_style: c_int,
}

#[repr(C)]
struct TranscribeVadSessionParams {
    struct_size: u64,
    n_threads: i32,
}

#[repr(C)]
struct TranscribeVadParams {
    struct_size: u64,
    threshold: c_double,
    neg_threshold: c_double,
    min_speech_ms: i32,
    min_silence_ms: i32,
    speech_pad_ms: i32,
    max_speech_ms: i32,
}

#[repr(C)]
struct TranscribeVadResult {
    struct_size: u64,
    n_probs: i32,
    first_frame: i64,
    n_segments: i32,
}

#[repr(C)]
struct TranscribeVadSegment {
    struct_size: u64,
    start_sample: i64,
    end_sample: i64,
}

type FnVersion = unsafe extern "C" fn() -> *const c_char;
type FnStatusString = unsafe extern "C" fn(c_int) -> *const c_char;
type FnAbiStructSize = unsafe extern "C" fn(c_int) -> usize;
type FnInitBackends = unsafe extern "C" fn(*const c_char) -> c_int;
type FnModelLoadParamsInit = unsafe extern "C" fn(*mut TranscribeModelLoadParams);
type FnSessionParamsInit = unsafe extern "C" fn(*mut TranscribeSessionParams);
type FnRunParamsInit = unsafe extern "C" fn(*mut TranscribeRunParams);
type FnModelLoadFile =
    unsafe extern "C" fn(*const c_char, *const TranscribeModelLoadParams, *mut *mut c_void) -> c_int;
type FnModelFree = unsafe extern "C" fn(*mut c_void);
type FnModelBackend = unsafe extern "C" fn(*const c_void) -> *const c_char;
type FnSessionInit =
    unsafe extern "C" fn(*mut c_void, *const TranscribeSessionParams, *mut *mut c_void) -> c_int;
type FnSessionFree = unsafe extern "C" fn(*mut c_void);
type FnRun =
    unsafe extern "C" fn(*mut c_void, *const c_float, c_int, *const TranscribeRunParams) -> c_int;
type FnFullText = unsafe extern "C" fn(*const c_void) -> *const c_char;
type FnAbortCallback = unsafe extern "C" fn(*mut c_void) -> bool;
type FnSetAbortCallback =
    unsafe extern "C" fn(*mut c_void, Option<FnAbortCallback>, *mut c_void);

type FnVadSessionParamsInit = unsafe extern "C" fn(*mut TranscribeVadSessionParams);
type FnVadParamsInit = unsafe extern "C" fn(*mut TranscribeVadParams);
type FnVadResultInit = unsafe extern "C" fn(*mut TranscribeVadResult);
type FnVadSegmentInit = unsafe extern "C" fn(*mut TranscribeVadSegment);
type FnVadSessionInit = unsafe extern "C" fn(
    *mut c_void,
    *const TranscribeVadSessionParams,
    *mut *mut c_void,
) -> c_int;
type FnVadSessionFree = unsafe extern "C" fn(*mut c_void);
type FnVadSetAbortCallback =
    unsafe extern "C" fn(*mut c_void, Option<FnAbortCallback>, *mut c_void);
type FnVadRun = unsafe extern "C" fn(
    *mut c_void,
    *const c_float,
    c_int,
    *const TranscribeVadParams,
) -> c_int;
type FnVadGetResult = unsafe extern "C" fn(*const c_void, *mut TranscribeVadResult) -> c_int;
type FnVadProbs = unsafe extern "C" fn(*const c_void) -> *const c_float;
type FnVadGetSegment =
    unsafe extern "C" fn(*const c_void, c_int, *mut TranscribeVadSegment) -> c_int;

struct TranscribeApi {
    _lib: Library,
    version: FnVersion,
    status_string: FnStatusString,
    abi_struct_size: FnAbiStructSize,
    init_backends: FnInitBackends,
    model_load_params_init: FnModelLoadParamsInit,
    session_params_init: FnSessionParamsInit,
    run_params_init: FnRunParamsInit,
    model_load_file: FnModelLoadFile,
    model_free: FnModelFree,
    model_backend: FnModelBackend,
    session_init: FnSessionInit,
    session_free: FnSessionFree,
    set_abort_callback: FnSetAbortCallback,
    run: FnRun,
    full_text: FnFullText,
    vad_session_params_init: FnVadSessionParamsInit,
    vad_params_init: FnVadParamsInit,
    vad_result_init: FnVadResultInit,
    vad_segment_init: FnVadSegmentInit,
    vad_session_init: FnVadSessionInit,
    vad_session_free: FnVadSessionFree,
    vad_set_abort_callback: FnVadSetAbortCallback,
    vad_run: FnVadRun,
    vad_get_result: FnVadGetResult,
    vad_probs: FnVadProbs,
    vad_get_segment: FnVadGetSegment,
}

// Function pointers and Library handle live for the entire process once initialized;
// all native compute and cache state are serialized behind `RuntimeState`'s mutex.
unsafe impl Send for TranscribeApi {}
unsafe impl Sync for TranscribeApi {}

struct CachedVad {
    path: PathBuf,
    session: *mut c_void,
    model: *mut c_void,
    api: Arc<TranscribeApi>,
}

unsafe impl Send for CachedVad {}

impl Drop for CachedVad {
    fn drop(&mut self) {
        if !self.session.is_null() {
            unsafe { (self.api.vad_session_free)(self.session) };
        }
        if !self.model.is_null() {
            unsafe { (self.api.model_free)(self.model) };
        }
    }
}

struct CachedAsrModel {
    model_id: String,
    model_file: PathBuf,
    backend: String,
    n_threads: c_int,
    session: *mut c_void,
    model: *mut c_void,
    api: Arc<TranscribeApi>,
}

unsafe impl Send for CachedAsrModel {}

impl Drop for CachedAsrModel {
    fn drop(&mut self) {
        // Session borrows model; always free session before model.
        if !self.session.is_null() {
            unsafe { (self.api.session_free)(self.session) };
        }
        if !self.model.is_null() {
            unsafe { (self.api.model_free)(self.model) };
        }
    }
}

#[derive(Default)]
struct NativeState {
    vad: Option<CachedVad>,
    asr: Option<CachedAsrModel>,
}

/// Lightweight lifecycle metadata kept separate from `NativeState` so acquiring
/// or dropping a `ModelHoldGuard` on the session coordinator thread never blocks
/// on native model loading or inference.
///
/// Lock ordering: always acquire `NATIVE_STATE` before `LIFECYCLE` when both are
/// needed; `LIFECYCLE` must never acquire `NATIVE_STATE`.
#[derive(Default)]
struct LifecycleState {
    shutting_down: bool,
    active_holds: usize,
    asr_generation: u64,
    has_cached_asr: bool,
}

static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);
static SHUTDOWN_TOKEN: OnceLock<CancellationToken> = OnceLock::new();
static ENGINE_GATE: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
static RUNTIME_API: OnceLock<Result<Arc<TranscribeApi>, String>> = OnceLock::new();
static NATIVE_STATE: OnceLock<Mutex<NativeState>> = OnceLock::new();
static LIFECYCLE: OnceLock<Mutex<LifecycleState>> = OnceLock::new();

fn shutdown_token() -> &'static CancellationToken {
    SHUTDOWN_TOKEN.get_or_init(CancellationToken::new)
}

fn engine_gate() -> &'static Arc<tokio::sync::Semaphore> {
    ENGINE_GATE.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(1)))
}

fn native_state() -> &'static Mutex<NativeState> {
    NATIVE_STATE.get_or_init(|| Mutex::new(NativeState::default()))
}

fn lifecycle_state() -> &'static Mutex<LifecycleState> {
    LIFECYCLE.get_or_init(|| Mutex::new(LifecycleState::default()))
}

fn is_shutting_down() -> bool {
    SHUTTING_DOWN.load(Ordering::SeqCst)
}

fn is_aborted(cancel: &CancellationToken) -> bool {
    cancel.is_cancelled() || is_shutting_down()
}

/// Cancels the worker token if the caller's async future is dropped early
/// (for example on `tokio::time::timeout` or task abort).
struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

async fn acquire_engine_permit(
    cancel: &CancellationToken,
) -> Result<tokio::sync::OwnedSemaphorePermit, AsrError> {
    if is_aborted(cancel) {
        return Err(AsrError::ServerError(CANCELLED_MESSAGE.into()));
    }
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(AsrError::ServerError(CANCELLED_MESSAGE.into())),
        _ = shutdown_token().cancelled() => Err(AsrError::ServerError(CANCELLED_MESSAGE.into())),
        permit = engine_gate().clone().acquire_owned() => {
            permit.map_err(|_| AsrError::ServerError(CANCELLED_MESSAGE.into()))
        }
    }
}

struct AbortContext {
    cancel: CancellationToken,
}

unsafe extern "C" fn abort_callback_trampoline(user_data: *mut c_void) -> bool {
    if is_shutting_down() {
        return true;
    }
    if user_data.is_null() {
        return false;
    }
    let ctx = &*(user_data as *const AbortContext);
    ctx.cancel.is_cancelled()
}

struct VadAbortGuard<'a> {
    api: &'a TranscribeApi,
    session: *mut c_void,
}

impl<'a> VadAbortGuard<'a> {
    fn install(api: &'a TranscribeApi, session: *mut c_void, ctx: &AbortContext) -> Self {
        unsafe {
            (api.vad_set_abort_callback)(
                session,
                Some(abort_callback_trampoline),
                ctx as *const AbortContext as *mut c_void,
            );
        }
        Self { api, session }
    }
}

impl Drop for VadAbortGuard<'_> {
    fn drop(&mut self) {
        unsafe {
            (self.api.vad_set_abort_callback)(self.session, None, std::ptr::null_mut());
        }
    }
}

struct AsrAbortGuard<'a> {
    api: &'a TranscribeApi,
    session: *mut c_void,
}

impl<'a> AsrAbortGuard<'a> {
    fn install(api: &'a TranscribeApi, session: *mut c_void, ctx: &AbortContext) -> Self {
        unsafe {
            (api.set_abort_callback)(
                session,
                Some(abort_callback_trampoline),
                ctx as *const AbortContext as *mut c_void,
            );
        }
        Self { api, session }
    }
}

impl Drop for AsrAbortGuard<'_> {
    fn drop(&mut self) {
        unsafe {
            (self.api.set_abort_callback)(self.session, None, std::ptr::null_mut());
        }
    }
}

/// RAII lease keeping the cached `transcribe.cpp` ASR model resident while a
/// recording session or transcription is active. When the last hold drops, a
/// single idle auto-unload countdown starts.
pub(crate) struct ModelHoldGuard {
    idle_delay: Duration,
    prewarm_cancel: Option<CancellationToken>,
}

impl ModelHoldGuard {
    fn acquire_with_delay(
        idle_delay: Duration,
        prewarm_cancel: Option<CancellationToken>,
    ) -> Option<Self> {
        let mut lc = lifecycle_state()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if lc.shutting_down || is_shutting_down() {
            return None;
        }
        lc.active_holds += 1;
        // Invalidate any pending idle unload timer while a session holds the model.
        lc.asr_generation = lc.asr_generation.wrapping_add(1);
        Some(Self {
            idle_delay,
            prewarm_cancel,
        })
    }

    fn acquire() -> Option<Self> {
        Self::acquire_with_delay(IDLE_UNLOAD_DELAY, None)
    }
}

impl Drop for ModelHoldGuard {
    fn drop(&mut self) {
        if let Some(cancel) = self.prewarm_cancel.take() {
            cancel.cancel();
        }
        let schedule_gen = {
            let mut lc = lifecycle_state()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            lc.active_holds = lc.active_holds.saturating_sub(1);
            if lc.active_holds == 0 && !lc.shutting_down && lc.has_cached_asr {
                lc.asr_generation = lc.asr_generation.wrapping_add(1);
                Some(lc.asr_generation)
            } else {
                None
            }
        };
        if let Some(generation) = schedule_gen {
            schedule_idle_unload_after(generation, self.idle_delay);
        }
    }
}

impl TranscribeApi {
    fn load(engine_dir: &Path) -> Result<Self, String> {
        let lib_path = engine_dir.join(transcribe_models::main_library_name());
        let lib = load_library(&lib_path)?;
        unsafe {
            macro_rules! sym {
                ($name:literal, $ty:ty) => {{
                    *lib.get::<$ty>($name)
                        .map_err(|e| format!("Missing symbol {}: {e}", String::from_utf8_lossy($name)))?
                }};
            }
            let api = Self {
                version: sym!(b"transcribe_version\0", FnVersion),
                status_string: sym!(b"transcribe_status_string\0", FnStatusString),
                abi_struct_size: sym!(b"transcribe_abi_struct_size\0", FnAbiStructSize),
                init_backends: sym!(b"transcribe_init_backends\0", FnInitBackends),
                model_load_params_init: sym!(b"transcribe_model_load_params_init\0", FnModelLoadParamsInit),
                session_params_init: sym!(b"transcribe_session_params_init\0", FnSessionParamsInit),
                run_params_init: sym!(b"transcribe_run_params_init\0", FnRunParamsInit),
                model_load_file: sym!(b"transcribe_model_load_file\0", FnModelLoadFile),
                model_free: sym!(b"transcribe_model_free\0", FnModelFree),
                model_backend: sym!(b"transcribe_model_backend\0", FnModelBackend),
                session_init: sym!(b"transcribe_session_init\0", FnSessionInit),
                session_free: sym!(b"transcribe_session_free\0", FnSessionFree),
                set_abort_callback: sym!(b"transcribe_set_abort_callback\0", FnSetAbortCallback),
                run: sym!(b"transcribe_run\0", FnRun),
                full_text: sym!(b"transcribe_full_text\0", FnFullText),
                vad_session_params_init: sym!(b"transcribe_vad_session_params_init\0", FnVadSessionParamsInit),
                vad_params_init: sym!(b"transcribe_vad_params_init\0", FnVadParamsInit),
                vad_result_init: sym!(b"transcribe_vad_result_init\0", FnVadResultInit),
                vad_segment_init: sym!(b"transcribe_vad_segment_init\0", FnVadSegmentInit),
                vad_session_init: sym!(b"transcribe_vad_session_init\0", FnVadSessionInit),
                vad_session_free: sym!(b"transcribe_vad_session_free\0", FnVadSessionFree),
                vad_set_abort_callback: sym!(b"transcribe_vad_set_abort_callback\0", FnVadSetAbortCallback),
                vad_run: sym!(b"transcribe_vad_run\0", FnVadRun),
                vad_get_result: sym!(b"transcribe_vad_get_result\0", FnVadGetResult),
                vad_probs: sym!(b"transcribe_vad_probs\0", FnVadProbs),
                vad_get_segment: sym!(b"transcribe_vad_get_segment\0", FnVadGetSegment),
                _lib: lib,
            };
            api.verify_abi()?;
            api.init_backends_dir(engine_dir)?;
            Ok(api)
        }
    }

    fn status_text(&self, code: c_int) -> String {
        unsafe { cstr_to_string((self.status_string)(code)) }
    }

    fn verify_abi(&self) -> Result<(), String> {
        let checks = [
            (
                "model_load_params",
                TRANSCRIBE_ABI_MODEL_LOAD_PARAMS,
                std::mem::size_of::<TranscribeModelLoadParams>(),
            ),
            (
                "session_params",
                TRANSCRIBE_ABI_SESSION_PARAMS,
                std::mem::size_of::<TranscribeSessionParams>(),
            ),
            (
                "run_params",
                TRANSCRIBE_ABI_RUN_PARAMS,
                std::mem::size_of::<TranscribeRunParams>(),
            ),
            (
                "vad_session_params",
                TRANSCRIBE_ABI_VAD_SESSION_PARAMS,
                std::mem::size_of::<TranscribeVadSessionParams>(),
            ),
            (
                "vad_params",
                TRANSCRIBE_ABI_VAD_PARAMS,
                std::mem::size_of::<TranscribeVadParams>(),
            ),
            (
                "vad_result",
                TRANSCRIBE_ABI_VAD_RESULT,
                std::mem::size_of::<TranscribeVadResult>(),
            ),
            (
                "vad_segment",
                TRANSCRIBE_ABI_VAD_SEGMENT,
                std::mem::size_of::<TranscribeVadSegment>(),
            ),
        ];
        for (name, id, rust_size) in checks {
            let native_size = unsafe { (self.abi_struct_size)(id) };
            if native_size != rust_size {
                return Err(format!(
                    "transcribe.cpp ABI mismatch for {name}: native={native_size}, rust={rust_size}"
                ));
            }
        }
        Ok(())
    }

    fn init_backends_dir(&self, engine_dir: &Path) -> Result<(), String> {
        let dir_str = path_to_cstring(engine_dir)?;
        let rc = unsafe { (self.init_backends)(dir_str.as_ptr()) };
        if rc != 0 {
            return Err(format!(
                "transcribe_init_backends({}) failed ({rc}): {}",
                engine_dir.display(),
                self.status_text(rc)
            ));
        }
        let version = unsafe { cstr_to_string((self.version)()) };
        log::info!(
            "Initialized transcribe.cpp {} from {}",
            version,
            engine_dir.display()
        );
        Ok(())
    }
}

#[cfg(target_os = "windows")]
fn load_library(path: &Path) -> Result<Library, String> {
    // Resolve sibling ggml*.dll from the same directory without mutating process PATH.
    const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x0000_0100;
    const LOAD_LIBRARY_SEARCH_DEFAULT_DIRS: u32 = 0x0000_1000;
    unsafe {
        libloading::os::windows::Library::load_with_flags(
            path,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        )
        .map(Library::from)
        .map_err(|e| format!("Failed to load `{}`: {e}", path.display()))
    }
}

#[cfg(not(target_os = "windows"))]
fn load_library(path: &Path) -> Result<Library, String> {
    unsafe {
        Library::new(path).map_err(|e| format!("Failed to load `{}`: {e}", path.display()))
    }
}

fn runtime_api_for(engine_dir: &Path) -> Result<Arc<TranscribeApi>, String> {
    if is_shutting_down() {
        return Err("Transcribe runtime is shutting down".into());
    }
    RUNTIME_API
        .get_or_init(|| TranscribeApi::load(engine_dir).map(Arc::new))
        .clone()
}

/// Immediately drop any cached ASR model (unmapping the GGUF file handle).
/// Called before deleting or replacing a model directory so Windows never fails
/// with a locked-file error.
pub fn evict_model_cache(model_id: Option<&str>) {
    let mut native = native_state()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let should_evict = match (&native.asr, model_id) {
        (Some(_), None) => true,
        (Some(cached), Some(target)) => cached.model_id == target,
        (None, _) => false,
    };
    if should_evict {
        if let Some(dropped) = native.asr.take() {
            let mut lc = lifecycle_state()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            lc.has_cached_asr = false;
            lc.asr_generation = lc.asr_generation.wrapping_add(1);
            log::info!(
                "Unloaded cached transcribe.cpp model ({})",
                dropped.model_id
            );
        }
    }
}

/// Stop accepting new `transcribe.cpp` prewarm/recognition tasks, abort any
/// in-flight native run, and release cached ASR + VAD models before process
/// exit. On Apple Silicon macOS this prevents `ggml-metal` static destructors
/// from hitting `GGML_ASSERT` / `SIGABRT` while Metal buffers are still live.
pub fn shutdown_before_exit() {
    SHUTTING_DOWN.store(true, Ordering::SeqCst);
    shutdown_token().cancel();
    {
        let mut lc = lifecycle_state()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        lc.shutting_down = true;
        lc.asr_generation = lc.asr_generation.wrapping_add(1);
    }
    if RUNTIME_API.get().is_none() {
        return;
    }
    let mut native = native_state()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dropped_asr = native.asr.take();
    let dropped_vad = native.vad.take();
    {
        let mut lc = lifecycle_state()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        lc.has_cached_asr = false;
    }
    if let Some(asr) = dropped_asr {
        log::info!(
            "Released cached transcribe.cpp ASR model ({}) before exit",
            asr.model_id
        );
    }
    if dropped_vad.is_some() {
        log::info!("Released cached Silero VAD session before exit");
    }
}

fn try_unload_idle_generation(generation: u64, delay: Duration) {
    let should_attempt = {
        let lc = lifecycle_state()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        !lc.shutting_down && lc.active_holds == 0 && lc.has_cached_asr && lc.asr_generation == generation
    };
    if !should_attempt {
        return;
    }
    let mut native = native_state()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let should_unload = {
        let lc = lifecycle_state()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        !lc.shutting_down && lc.active_holds == 0 && lc.asr_generation == generation
    };
    if should_unload {
        if let Some(dropped) = native.asr.take() {
            let mut lc = lifecycle_state()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            lc.has_cached_asr = false;
            log::info!(
                "Auto-unloaded idle transcribe.cpp model ({}) after {}s",
                dropped.model_id,
                delay.as_secs()
            );
        }
    }
}

fn schedule_idle_unload_after(generation: u64, delay: Duration) {
    let task = async move {
        tokio::time::sleep(delay).await;
        let _ = tokio::task::spawn_blocking(move || {
            try_unload_idle_generation(generation, delay);
        })
        .await;
    };
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(task);
    } else {
        tauri::async_runtime::spawn(task);
    }
}

/// Prewarm the bundled `transcribe.cpp` runtime, Silero VAD, and selected GGUF model
/// in the background when recording starts. Never blocks microphone opening.
///
/// Returns an RAII `ModelHoldGuard` owned by the recording session. While the
/// guard is alive, the model will not be auto-unloaded (even on recordings longer
/// than 60s). Dropping the guard (on completion, cancellation, or error) starts
/// the idle auto-unload countdown once no other hold remains.
pub(crate) fn prewarm_for_recording(model_id: String) -> Option<ModelHoldGuard> {
    if is_shutting_down() {
        return None;
    }
    let Ok(models) = TranscribeModels::global() else {
        return None;
    };
    let Ok(engine_dir) = models.engine_dir() else {
        return None;
    };
    let Ok(vad_path) = models.vad_model_path() else {
        return None;
    };
    let Ok(lease) = models.lease(&model_id) else {
        return None;
    };
    let prewarm_cancel = CancellationToken::new();
    let hold = ModelHoldGuard::acquire_with_delay(IDLE_UNLOAD_DELAY, Some(prewarm_cancel.clone()))?;
    let model_file = lease.model_file.clone();

    tauri::async_runtime::spawn(async move {
        let Ok(permit) = acquire_engine_permit(&prewarm_cancel).await else {
            return;
        };
        let res = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            // Keep model lease only while loading; eviction unmaps before delete/replace.
            let _lease = lease;
            prewarm_blocking(&engine_dir, &vad_path, &model_id, &model_file)
        })
        .await;
        match res {
            Ok(Ok(Some(generation))) => schedule_idle_unload_after(generation, IDLE_UNLOAD_DELAY),
            Ok(Ok(None)) => {}
            Ok(Err(e)) => log::warn!("Transcribe background prewarm failed: {e}"),
            Err(e) => log::warn!("Transcribe background prewarm task failed: {e}"),
        }
    });

    Some(hold)
}

/// Loads VAD and ASR into cache for an active recording hold.
/// Returns `Some(generation)` only if the session hold already dropped while
/// loading was in progress, so the caller schedules an idle unload instead of
/// leaving the freshly loaded model resident forever.
fn prewarm_blocking(
    engine_dir: &Path,
    vad_path: &Path,
    model_id: &str,
    model_file: &Path,
) -> Result<Option<u64>, String> {
    {
        let lc = lifecycle_state()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if lc.shutting_down || lc.active_holds == 0 {
            return Ok(None);
        }
    }

    let api = runtime_api_for(engine_dir)?;
    let mut native = native_state()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    {
        let lc = lifecycle_state()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if lc.shutting_down || lc.active_holds == 0 {
            return Ok(None);
        }
    }

    ensure_vad_loaded(&api, &mut native, vad_path)?;
    ensure_asr_loaded(&api, &mut native, model_id, model_file)?;

    let mut lc = lifecycle_state()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if lc.shutting_down {
        native.asr = None;
        native.vad = None;
        lc.has_cached_asr = false;
        return Ok(None);
    }
    lc.has_cached_asr = native.asr.is_some();
    if lc.active_holds == 0 && lc.has_cached_asr {
        lc.asr_generation = lc.asr_generation.wrapping_add(1);
        Ok(Some(lc.asr_generation))
    } else {
        Ok(None)
    }
}

fn ensure_vad_loaded(
    api: &Arc<TranscribeApi>,
    state: &mut NativeState,
    vad_path: &Path,
) -> Result<(), String> {
    if state.vad.as_ref().is_some_and(|v| v.path == vad_path) {
        return Ok(());
    }
    state.vad = None;

    let started = Instant::now();
    let cpath = path_to_cstring(vad_path)?;
    let mut load_params = unsafe { std::mem::zeroed::<TranscribeModelLoadParams>() };
    unsafe { (api.model_load_params_init)(&mut load_params) };
    // Silero VAD upstream recommends CPU for reference fidelity; 1 thread runs in a few ms.
    load_params.backend = TRANSCRIBE_BACKEND_CPU;

    let mut model_ptr: *mut c_void = std::ptr::null_mut();
    let rc = unsafe { (api.model_load_file)(cpath.as_ptr(), &load_params, &mut model_ptr) };
    if rc != 0 || model_ptr.is_null() {
        return Err(format!(
            "Failed to load Silero VAD `{}` ({rc}): {}",
            vad_path.display(),
            api.status_text(rc)
        ));
    }

    let mut sess_params = unsafe { std::mem::zeroed::<TranscribeVadSessionParams>() };
    unsafe { (api.vad_session_params_init)(&mut sess_params) };
    sess_params.n_threads = 1;

    let mut sess_ptr: *mut c_void = std::ptr::null_mut();
    let rc = unsafe { (api.vad_session_init)(model_ptr, &sess_params, &mut sess_ptr) };
    if rc != 0 || sess_ptr.is_null() {
        unsafe { (api.model_free)(model_ptr) };
        return Err(format!(
            "transcribe_vad_session_init failed ({rc}): {}",
            api.status_text(rc)
        ));
    }

    log::info!(
        "Loaded bundled Silero VAD in {} ms",
        started.elapsed().as_millis()
    );
    state.vad = Some(CachedVad {
        path: vad_path.to_path_buf(),
        session: sess_ptr,
        model: model_ptr,
        api: api.clone(),
    });
    Ok(())
}

/// Runs Silero VAD on 16 kHz mono PCM and returns all detected speech segment
/// sample spans `(start, end)`, or an empty Vec when no human speech is detected.
fn detect_speech_segments(
    api: &TranscribeApi,
    vad: &CachedVad,
    pcm: &[f32],
    cancel: &CancellationToken,
) -> Result<Vec<(usize, usize)>, AsrError> {
    if pcm.is_empty() {
        return Ok(Vec::new());
    }
    if is_aborted(cancel) {
        return Err(AsrError::ServerError(CANCELLED_MESSAGE.into()));
    }

    let mut params = unsafe { std::mem::zeroed::<TranscribeVadParams>() };
    unsafe { (api.vad_params_init)(&mut params) };
    params.threshold = VAD_THRESHOLD;
    params.min_speech_ms = VAD_MIN_SPEECH_MS;
    params.min_silence_ms = VAD_MIN_SILENCE_MS;
    params.speech_pad_ms = VAD_SPEECH_PAD_MS;

    let abort_ctx = AbortContext {
        cancel: cancel.clone(),
    };
    let _abort_guard = VadAbortGuard::install(api, vad.session, &abort_ctx);

    let started = Instant::now();
    let rc = unsafe { (api.vad_run)(vad.session, pcm.as_ptr(), pcm.len() as c_int, &params) };
    drop(_abort_guard);

    if rc == TRANSCRIBE_ERR_ABORTED || is_aborted(cancel) {
        return Err(AsrError::ServerError(CANCELLED_MESSAGE.into()));
    }
    if rc != 0 {
        return Err(AsrError::ServerError(format!(
            "transcribe_vad_run failed ({rc}): {}",
            api.status_text(rc)
        )));
    }

    let mut result = unsafe { std::mem::zeroed::<TranscribeVadResult>() };
    unsafe { (api.vad_result_init)(&mut result) };
    let rc = unsafe { (api.vad_get_result)(vad.session, &mut result) };
    if rc != 0 {
        return Err(AsrError::ServerError(format!(
            "transcribe_vad_get_result failed ({rc}): {}",
            api.status_text(rc)
        )));
    }

    let max_prob = if result.n_probs > 0 {
        let probs_ptr = unsafe { (api.vad_probs)(vad.session) };
        if probs_ptr.is_null() {
            0.0
        } else {
            let slice = unsafe { std::slice::from_raw_parts(probs_ptr, result.n_probs as usize) };
            slice.iter().copied().fold(0.0_f32, f32::max)
        }
    } else {
        0.0
    };

    let vad_ms = started.elapsed().as_millis();
    if result.n_segments <= 0 {
        log::info!(
            "Silero VAD detected no speech: audio_s={:.2} max_prob={:.3} threshold={:.2} vad_ms={}",
            pcm.len() as f64 / 16_000.0,
            max_prob,
            VAD_THRESHOLD,
            vad_ms
        );
        return Ok(Vec::new());
    }

    let mut segments = Vec::with_capacity(result.n_segments as usize);
    for idx in 0..result.n_segments {
        let mut seg = unsafe { std::mem::zeroed::<TranscribeVadSegment>() };
        unsafe { (api.vad_segment_init)(&mut seg) };
        let rc = unsafe { (api.vad_get_segment)(vad.session, idx, &mut seg) };
        if rc != 0 {
            return Err(AsrError::ServerError(format!(
                "transcribe_vad_get_segment({idx}) failed ({rc}): {}",
                api.status_text(rc)
            )));
        }
        let start = seg.start_sample.max(0) as usize;
        let end = (seg.end_sample.max(0) as usize).min(pcm.len());
        if end > start {
            segments.push((start, end));
        }
    }

    if let (Some(first), Some(last)) = (segments.first(), segments.last()) {
        log::info!(
            "Silero VAD found {} segment(s): span={:.2}s..{:.2}s / {:.2}s max_prob={:.3} vad_ms={}",
            segments.len(),
            first.0 as f64 / 16_000.0,
            last.1 as f64 / 16_000.0,
            pcm.len() as f64 / 16_000.0,
            max_prob,
            vad_ms
        );
    }

    Ok(segments)
}

/// Groups Silero VAD speech segments into inference chunks bounded by
/// `max_chunk_samples` (and splits any single continuous speech segment longer
/// than `max_single_segment_samples`). Short dictations stay a single chunk.
fn plan_speech_chunks(
    segments: &[(usize, usize)],
    max_chunk_samples: usize,
    max_single_segment_samples: usize,
) -> Vec<(usize, usize)> {
    let mut chunks: Vec<(usize, usize)> = Vec::new();
    let mut current: Option<(usize, usize)> = None;

    for &(seg_start, seg_end) in segments {
        if seg_end <= seg_start {
            continue;
        }
        if seg_end - seg_start > max_single_segment_samples {
            if let Some(cur) = current.take() {
                chunks.push(cur);
            }
            let mut pos = seg_start;
            while pos < seg_end {
                let remaining = seg_end - pos;
                let end = if remaining <= max_single_segment_samples {
                    seg_end
                } else {
                    pos + max_chunk_samples
                };
                chunks.push((pos, end));
                pos = end;
            }
            continue;
        }

        if let Some((cur_start, cur_end)) = current {
            if seg_end.saturating_sub(cur_start) <= max_chunk_samples {
                current = Some((cur_start, seg_end.max(cur_end)));
            } else {
                chunks.push((cur_start, cur_end));
                current = Some((seg_start, seg_end));
            }
        } else {
            current = Some((seg_start, seg_end));
        }
    }

    if let Some(cur) = current {
        chunks.push(cur);
    }
    chunks
}

fn is_cjk_or_fullwidth(ch: char) -> bool {
    matches!(
        ch,
        '\u{3000}'..='\u{303F}'
            | '\u{3040}'..='\u{30FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FF00}'..='\u{FFEF}'
    )
}

fn join_chunk_transcripts(parts: &[String]) -> String {
    let mut out = String::new();
    for raw in parts {
        let part = raw.trim();
        if part.is_empty() {
            continue;
        }
        if let (Some(prev), Some(next)) = (out.chars().last(), part.chars().next()) {
            if !prev.is_whitespace()
                && !next.is_whitespace()
                && !is_cjk_or_fullwidth(prev)
                && !is_cjk_or_fullwidth(next)
            {
                out.push(' ');
            }
        }
        out.push_str(part);
    }
    out
}

fn ensure_asr_loaded(
    api: &Arc<TranscribeApi>,
    state: &mut NativeState,
    model_id: &str,
    model_file: &Path,
) -> Result<bool, String> {
    if state
        .asr
        .as_ref()
        .is_some_and(|c| c.model_id == model_id && c.model_file == model_file)
    {
        return Ok(false);
    }

    // Drop any previous model before loading the new one to keep peak memory bounded.
    state.asr = None;

    let (backend, n_threads) = preferred_backend_and_threads();
    let model_cpath = path_to_cstring(model_file)?;

    let mut load_params = unsafe { std::mem::zeroed::<TranscribeModelLoadParams>() };
    unsafe { (api.model_load_params_init)(&mut load_params) };
    load_params.backend = backend;

    let started = Instant::now();
    let mut model_ptr: *mut c_void = std::ptr::null_mut();
    let rc = unsafe { (api.model_load_file)(model_cpath.as_ptr(), &load_params, &mut model_ptr) };
    if rc != 0 || model_ptr.is_null() {
        return Err(format!(
            "transcribe_model_load_file failed ({rc}): {}",
            api.status_text(rc)
        ));
    }

    let mut sess_params = unsafe { std::mem::zeroed::<TranscribeSessionParams>() };
    unsafe { (api.session_params_init)(&mut sess_params) };
    sess_params.n_threads = n_threads;

    let mut sess_ptr: *mut c_void = std::ptr::null_mut();
    let rc = unsafe { (api.session_init)(model_ptr, &sess_params, &mut sess_ptr) };
    if rc != 0 || sess_ptr.is_null() {
        unsafe { (api.model_free)(model_ptr) };
        return Err(format!(
            "transcribe_session_init failed ({rc}): {}",
            api.status_text(rc)
        ));
    }

    let actual_backend = unsafe { cstr_to_string((api.model_backend)(model_ptr)) };
    log::info!(
        "Loaded transcribe.cpp model {} ({}, threads={}) in {} ms",
        model_id,
        actual_backend,
        n_threads,
        started.elapsed().as_millis()
    );
    state.asr = Some(CachedAsrModel {
        model_id: model_id.to_string(),
        model_file: model_file.to_path_buf(),
        backend: actual_backend,
        n_threads,
        session: sess_ptr,
        model: model_ptr,
        api: api.clone(),
    });
    Ok(true)
}

pub struct TranscribeLocalAsrClient {
    config: AsrConfig,
}

impl TranscribeLocalAsrClient {
    pub fn new(config: AsrConfig) -> Self {
        Self { config }
    }

    pub async fn transcribe_file(
        &self,
        path: &Path,
        cancel: CancellationToken,
    ) -> Result<String, AsrError> {
        // Child token + drop guard ensures caller timeouts or early future drops
        // (e.g. retranscribe 300s timeout or probe 90s timeout) immediately cancel
        // the blocking worker instead of letting remaining chunks hold the engine.
        let worker_cancel = cancel.child_token();
        let _cancel_on_drop = CancelOnDrop(worker_cancel.clone());

        if is_aborted(&worker_cancel) {
            return Err(AsrError::ServerError(CANCELLED_MESSAGE.into()));
        }

        let models = TranscribeModels::global().map_err(AsrError::ConnectionFailed)?;
        let local_error = |error: String| {
            AsrError::ConnectionFailed(transcribe_models::recognition_error_message(&error))
        };
        let engine_dir = models.engine_dir().map_err(local_error)?;
        let vad_path = models.vad_model_path().map_err(local_error)?;
        let model_id = self.config.transcribe_local_model.clone();

        // Wait for exclusive local engine access asynchronously so a cancelled or
        // timed-out queued request exits immediately without holding a model lease,
        // hold guard, or blocking worker thread.
        let permit = acquire_engine_permit(&worker_cancel).await?;

        let Some(hold) = ModelHoldGuard::acquire() else {
            return Err(AsrError::ServerError(CANCELLED_MESSAGE.into()));
        };
        let lease = models.lease(&model_id).map_err(local_error)?;

        let path = path.to_path_buf();
        let language = normalize_language(&self.config.transcribe_local_language);
        let vocabulary = build_vocabulary(&self.config);
        let model_file = lease.model_file.clone();

        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let _hold = hold;
            let _lease = lease;
            transcribe_file_blocking_with_cache(
                &engine_dir,
                &vad_path,
                &model_id,
                &model_file,
                &path,
                language.as_deref(),
                &vocabulary,
                &worker_cancel,
            )
        })
        .await
        .map_err(|e| AsrError::ServerError(format!("Transcribe local task failed: {e}")))?
    }
}

fn preferred_backend_and_threads() -> (c_int, c_int) {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        (TRANSCRIBE_BACKEND_METAL, 0)
    } else {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get() as c_int)
            .unwrap_or(CPU_MAX_THREADS);
        (TRANSCRIBE_BACKEND_CPU, cores.clamp(1, CPU_MAX_THREADS))
    }
}

fn transcribe_file_blocking_with_cache(
    engine_dir: &Path,
    vad_path: &Path,
    model_id: &str,
    model_file: &Path,
    audio_path: &Path,
    language: Option<&str>,
    vocabulary: &[String],
    cancel: &CancellationToken,
) -> Result<String, AsrError> {
    if is_aborted(cancel) {
        return Err(AsrError::ServerError(CANCELLED_MESSAGE.into()));
    }

    let pcm = decode_audio_to_f32_16k(audio_path)?;
    if pcm.is_empty() {
        return Err(AsrError::ServerError(
            "`transcribe.cpp` produced no transcript (empty audio)".into(),
        ));
    }
    if is_aborted(cancel) {
        return Err(AsrError::ServerError(CANCELLED_MESSAGE.into()));
    }

    let api = runtime_api_for(engine_dir).map_err(AsrError::ConnectionFailed)?;
    let mut native = native_state()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if is_aborted(cancel) {
        return Err(AsrError::ServerError(CANCELLED_MESSAGE.into()));
    }

    ensure_vad_loaded(&api, &mut native, vad_path).map_err(AsrError::ConnectionFailed)?;

    let segments = detect_speech_segments(&api, native.vad.as_ref().unwrap(), &pcm, cancel)?;
    if segments.is_empty() {
        return Err(AsrError::ServerError(
            "`transcribe.cpp` produced no transcript (no speech detected by VAD)".into(),
        ));
    }

    let chunks = plan_speech_chunks(&segments, MAX_CHUNK_SAMPLES, MAX_SINGLE_SEGMENT_SAMPLES);
    if chunks.is_empty() {
        return Err(AsrError::ServerError(
            "`transcribe.cpp` produced no transcript (no speech detected by VAD)".into(),
        ));
    }

    if is_aborted(cancel) {
        return Err(AsrError::ServerError(CANCELLED_MESSAGE.into()));
    }

    let load_started = Instant::now();
    let loaded_now =
        ensure_asr_loaded(&api, &mut native, model_id, model_file).map_err(AsrError::ServerError)?;
    let load_ms = if loaded_now {
        load_started.elapsed().as_millis()
    } else {
        0
    };
    {
        let mut lc = lifecycle_state()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if lc.shutting_down {
            native.asr = None;
            native.vad = None;
            lc.has_cached_asr = false;
            return Err(AsrError::ServerError(CANCELLED_MESSAGE.into()));
        }
        lc.has_cached_asr = native.asr.is_some();
    }

    let cached = native.asr.as_ref().expect("cached ASR model");

    let lang_cstr = language
        .map(|l| CString::new(l).map_err(|_| AsrError::ProtocolError("Invalid language".into())))
        .transpose()?;
    let vocab_cstrs: Vec<CString> = vocabulary
        .iter()
        .filter_map(|w| CString::new(w.as_str()).ok())
        .collect();
    let vocab_ptrs: Vec<*const c_char> = vocab_cstrs.iter().map(|s| s.as_ptr()).collect();

    let mut run_params = unsafe { std::mem::zeroed::<TranscribeRunParams>() };
    unsafe { (api.run_params_init)(&mut run_params) };
    if let Some(ref lang) = lang_cstr {
        run_params.language = lang.as_ptr();
    }
    if !vocab_ptrs.is_empty() {
        run_params.vocabulary = vocab_ptrs.as_ptr();
        run_params.n_vocabulary = vocab_ptrs.len() as i32;
    }

    let abort_ctx = AbortContext {
        cancel: cancel.clone(),
    };
    let _abort_guard = AsrAbortGuard::install(&api, cached.session, &abort_ctx);

    let run_started = Instant::now();
    let mut chunk_texts: Vec<String> = Vec::with_capacity(chunks.len());
    let mut total_speech_samples: usize = 0;

    for (chunk_idx, &(start, end)) in chunks.iter().enumerate() {
        if is_aborted(cancel) {
            log::info!(
                "Transcribe local ASR cancelled before chunk {}/{}",
                chunk_idx + 1,
                chunks.len()
            );
            return Err(AsrError::ServerError(CANCELLED_MESSAGE.into()));
        }
        let slice = &pcm[start..end];
        total_speech_samples += slice.len();
        let rc = unsafe {
            (api.run)(
                cached.session,
                slice.as_ptr(),
                slice.len() as c_int,
                &run_params,
            )
        };
        if rc == TRANSCRIBE_ERR_ABORTED || is_aborted(cancel) {
            log::info!(
                "Transcribe local ASR aborted during chunk {}/{}",
                chunk_idx + 1,
                chunks.len()
            );
            return Err(AsrError::ServerError(CANCELLED_MESSAGE.into()));
        }
        if rc != 0 {
            return Err(AsrError::ServerError(format!(
                "transcribe_run failed ({rc}): {}",
                api.status_text(rc)
            )));
        }
        let chunk_text = unsafe { cstr_to_string((api.full_text)(cached.session)) }
            .trim()
            .to_string();
        if !chunk_text.is_empty() {
            chunk_texts.push(chunk_text);
        }
    }

    let text = join_chunk_transcripts(&chunk_texts);
    let run_ms = run_started.elapsed().as_millis();
    log::info!(
        "Transcribe local ASR completed: backend={} threads={} audio_s={:.2} speech_s={:.2} chunks={} load_ms={} cache_hit={} run_ms={} vocab={}",
        cached.backend,
        cached.n_threads,
        pcm.len() as f64 / 16_000.0,
        total_speech_samples as f64 / 16_000.0,
        chunks.len(),
        load_ms,
        !loaded_now,
        run_ms,
        vocab_ptrs.len(),
    );

    if text.is_empty() {
        return Err(AsrError::ServerError(
            "`transcribe.cpp` produced no transcript".into(),
        ));
    }

    Ok(text)
}

fn normalize_language(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "chinese" | "zh" | "zh-cn" | "zh-hans" | "zh-tw" | "zh-hant" => Some("zh".into()),
        "english" | "en" | "en-us" | "en-gb" => Some("en".into()),
        "auto" => None,
        other => Some(other.to_string()),
    }
}

fn build_vocabulary(config: &AsrConfig) -> Vec<String> {
    if !config.transcribe_local_use_dictionary {
        return Vec::new();
    }
    let mut words: Vec<String> = Vec::new();
    for hotword in &config.hotwords {
        let word = hotword.trim();
        if word.is_empty() || word.contains('\0') || words.iter().any(|w| w == word) {
            continue;
        }
        words.push(word.to_string());
        if words.len() >= MAX_VOCAB_HOTWORDS {
            break;
        }
    }
    words
}

fn decode_audio_to_f32_16k(path: &Path) -> Result<Vec<f32>, AsrError> {
    let bytes = std::fs::read(path).map_err(|e| {
        AsrError::ConnectionFailed(format!(
            "Transcribe local ASR: cannot read audio file `{}`: {e}",
            path.display()
        ))
    })?;
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return decode_wav_to_f32_16k(&bytes);
    }

    let pcm_bytes = super::ogg_decoder::decode_ogg_opus_to_pcm16k(path).map_err(|e| {
        AsrError::ProtocolError(format!(
            "Transcribe local ASR: could not decode `{}`: {e}",
            path.display()
        ))
    })?;
    Ok(pcm16le_bytes_to_f32(&pcm_bytes))
}

fn decode_wav_to_f32_16k(bytes: &[u8]) -> Result<Vec<f32>, AsrError> {
    let mut pos = 12;
    let mut audio_format: Option<u16> = None;
    let mut channels: Option<u16> = None;
    let mut sample_rate: Option<u32> = None;
    let mut bits_per_sample: Option<u16> = None;
    let mut data: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let chunk_id = &bytes[pos..pos + 4];
        let chunk_size = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        pos += 8;
        let end = pos.saturating_add(chunk_size).min(bytes.len());
        if chunk_id == b"fmt " && end - pos >= 16 {
            audio_format = Some(u16::from_le_bytes([bytes[pos], bytes[pos + 1]]));
            channels = Some(u16::from_le_bytes([bytes[pos + 2], bytes[pos + 3]]));
            sample_rate = Some(u32::from_le_bytes([
                bytes[pos + 4],
                bytes[pos + 5],
                bytes[pos + 6],
                bytes[pos + 7],
            ]));
            bits_per_sample = Some(u16::from_le_bytes([bytes[pos + 14], bytes[pos + 15]]));
        } else if chunk_id == b"data" {
            data = Some(&bytes[pos..end]);
            break;
        }
        // Chunks are word-aligned (padded to even byte count).
        pos = end + (chunk_size & 1);
    }

    let (Some(fmt), Some(ch), Some(sr), Some(bits), Some(raw)) =
        (audio_format, channels, sample_rate, bits_per_sample, data)
    else {
        return Err(AsrError::ProtocolError("Invalid WAV header".into()));
    };
    if fmt != 1 || bits != 16 || ch == 0 || sr == 0 {
        return Err(AsrError::ProtocolError(format!(
            "Unsupported WAV format (fmt={fmt}, bits={bits}, channels={ch}, sample_rate={sr})"
        )));
    }

    if sr == 16_000 && ch == 1 {
        return Ok(pcm16le_bytes_to_f32(raw));
    }

    let mono_bytes: Vec<u8> = if ch == 1 {
        raw.to_vec()
    } else {
        let frame_bytes = (ch as usize) * 2;
        raw.chunks_exact(frame_bytes)
            .flat_map(|frame| {
                let sum: i32 = frame
                    .chunks_exact(2)
                    .map(|c| i16::from_le_bytes([c[0], c[1]]) as i32)
                    .sum();
                ((sum / ch as i32) as i16).to_le_bytes()
            })
            .collect()
    };
    let pcm_16k = if sr == 16_000 {
        mono_bytes
    } else {
        resample_to_16k(&mono_bytes, sr)
    };
    Ok(pcm16le_bytes_to_f32(&pcm_16k))
}

fn pcm16le_bytes_to_f32(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(2)
        .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
        .collect()
}

fn path_to_cstring(path: &Path) -> Result<CString, String> {
    let s = path
        .to_str()
        .ok_or_else(|| format!("Path is not valid UTF-8: {}", path.display()))?;
    CString::new(s).map_err(|_| format!("Path contains interior NUL byte: {}", path.display()))
}

unsafe fn cstr_to_string(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    CStr::from_ptr(ptr).to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev_engine_and_vad() -> (PathBuf, PathBuf) {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let subdir = if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
            "windows-x86_64"
        } else {
            "macos-aarch64"
        };
        let vendor = manifest_dir.join("vendor/transcribe-cpp");
        (
            vendor.join(subdir),
            vendor.join(transcribe_models::VAD_MODEL_FILENAME),
        )
    }

    #[test]
    fn normalize_language_maps_legacy_and_bcp47_names() {
        assert_eq!(normalize_language("Chinese").as_deref(), Some("zh"));
        assert_eq!(normalize_language("zh").as_deref(), Some("zh"));
        assert_eq!(normalize_language("English").as_deref(), Some("en"));
        assert_eq!(normalize_language("en-US").as_deref(), Some("en"));
        assert_eq!(normalize_language(""), None);
        assert_eq!(normalize_language("  auto  "), None);
    }

    #[test]
    fn build_vocabulary_deduplicates_and_respects_toggle_and_cap() {
        let mut config = AsrConfig::default();
        config.transcribe_local_use_dictionary = true;
        config.hotwords = (0..80)
            .map(|i| format!("term-{i}"))
            .chain(vec!["term-0".into(), "  ".into()])
            .collect();
        let vocab = build_vocabulary(&config);
        assert_eq!(vocab.len(), MAX_VOCAB_HOTWORDS);
        assert_eq!(vocab[0], "term-0");

        config.transcribe_local_use_dictionary = false;
        assert!(build_vocabulary(&config).is_empty());
    }

    #[test]
    fn plan_speech_chunks_keeps_short_single_and_splits_long_recordings() {
        // Short recording stays one contiguous chunk covering first..last segment.
        let short = vec![(1_000, 40_000), (60_000, 120_000)];
        assert_eq!(
            plan_speech_chunks(&short, MAX_CHUNK_SAMPLES, MAX_SINGLE_SEGMENT_SAMPLES),
            vec![(1_000, 120_000)]
        );

        // Long recording splits cleanly at natural pauses around 25s.
        let long = vec![
            (0, 180_000),
            (200_000, 380_000),
            (410_000, 620_000),
            (650_000, 820_000),
        ];
        assert_eq!(
            plan_speech_chunks(&long, MAX_CHUNK_SAMPLES, MAX_SINGLE_SEGMENT_SAMPLES),
            vec![(0, 380_000), (410_000, 620_000), (650_000, 820_000)]
        );

        // A single 65s continuous speech segment splits into <=30s sub-chunks.
        let continuous = vec![(0, 65 * 16_000)];
        assert_eq!(
            plan_speech_chunks(&continuous, MAX_CHUNK_SAMPLES, MAX_SINGLE_SEGMENT_SAMPLES),
            vec![(0, 25 * 16_000), (25 * 16_000, 50 * 16_000), (50 * 16_000, 65 * 16_000)]
        );
    }

    #[test]
    fn join_chunk_transcripts_handles_cjk_and_latin_boundaries() {
        assert_eq!(
            join_chunk_transcripts(&["Hello world.".into(), "How are you?".into()]),
            "Hello world. How are you?"
        );
        assert_eq!(
            join_chunk_transcripts(&["今天天气不错，".into(), "我们去散步吧。".into()]),
            "今天天气不错，我们去散步吧。"
        );
        assert_eq!(
            join_chunk_transcripts(&["  ".into(), "VoiceX".into(), "测试".into()]),
            "VoiceX测试"
        );
    }

    #[test]
    fn vendored_transcribe_library_loads_matches_abi_and_silero_vad_filters_noise() {
        if !transcribe_models::supported() {
            return;
        }
        let (engine_dir, vad_path) = dev_engine_and_vad();
        let api = runtime_api_for(&engine_dir)
            .expect("vendored transcribe.cpp library should load and match ABI");
        let version = unsafe { cstr_to_string((api.version)()) };
        assert_eq!(version, "0.6.0");

        let mut native = native_state().lock().unwrap();
        ensure_vad_loaded(&api, &mut native, &vad_path).expect("bundled Silero VAD should load");
        let vad = native.vad.as_ref().unwrap();
        let cancel = CancellationToken::new();

        // 1. Pure silence -> no speech
        let silence = vec![0.0_f32; 32_000];
        assert!(
            detect_speech_segments(&api, vad, &silence, &cancel)
                .unwrap()
                .is_empty(),
            "pure silence must produce no VAD speech"
        );

        // 2. Steady room/fan background noise (~ -36 dBFS pseudo-random noise) -> no speech
        let mut seed: u32 = 0x1234_5678;
        let noise: Vec<f32> = (0..48_000)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let unit = ((seed >> 8) as f32 / ((1u32 << 24) as f32)) * 2.0 - 1.0;
                unit * 0.015
            })
            .collect();
        assert!(
            detect_speech_segments(&api, vad, &noise, &cancel)
                .unwrap()
                .is_empty(),
            "steady non-speech background noise must produce no VAD speech"
        );

        // 3. Real speech (provider-probe.ogg) -> speech detected!
        let probe_ogg = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("provider-probe.ogg");
        let speech_pcm = decode_audio_to_f32_16k(&probe_ogg).unwrap();
        let segments = detect_speech_segments(&api, vad, &speech_pcm, &cancel).unwrap();
        assert!(
            !segments.is_empty(),
            "real speech clip must be detected by Silero VAD"
        );
        assert!(segments[0].1 > segments[0].0);

        // 4. Cancelled token aborts before running VAD.
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let err = detect_speech_segments(&api, vad, &speech_pcm, &cancelled)
            .expect_err("cancelled VAD should fail with cancellation error");
        assert!(err.to_string().contains(CANCELLED_MESSAGE));

        // Release VAD session cleanly before test process exit.
        native.vad = None;
    }

    #[tokio::test]
    async fn queued_engine_permit_cancels_immediately_while_busy() {
        let active_permit = engine_gate().clone().acquire_owned().await.unwrap();
        let queued_cancel = CancellationToken::new();
        let cancel_trigger = queued_cancel.clone();

        let started = Instant::now();
        let waiter = tokio::spawn(async move { acquire_engine_permit(&queued_cancel).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        cancel_trigger.cancel();

        let result = tokio::time::timeout(Duration::from_millis(200), waiter)
            .await
            .expect("queued waiter must exit immediately on cancellation")
            .unwrap();
        let err = result.expect_err("cancelled queued waiter must fail");
        assert!(err.to_string().contains(CANCELLED_MESSAGE));
        assert!(
            started.elapsed() < Duration::from_millis(200),
            "cancellation must not wait for active permit holder"
        );
        drop(active_permit);
    }

    #[tokio::test]
    async fn cancel_on_drop_notifies_worker_when_future_times_out() {
        let caller_cancel = CancellationToken::new();
        let worker_cancel = caller_cancel.child_token();
        let observed = worker_cancel.clone();

        let timed_out = tokio::time::timeout(Duration::from_millis(20), async move {
            let _guard = CancelOnDrop(worker_cancel);
            std::future::pending::<()>().await;
        })
        .await;

        assert!(timed_out.is_err());
        assert!(
            observed.is_cancelled(),
            "dropping timed-out future must cancel worker token"
        );
        assert!(
            !caller_cancel.is_cancelled(),
            "child token drop must not mutate caller token"
        );
    }

    #[tokio::test]
    #[ignore = "requires a local GGUF model path in VOICEX_TEST_TRANSCRIBE_GGUF"]
    async fn live_prewarm_cache_hit_and_vad_noise_rejection() {
        let model_file = PathBuf::from(
            std::env::var("VOICEX_TEST_TRANSCRIBE_GGUF")
                .expect("set VOICEX_TEST_TRANSCRIBE_GGUF to a Qwen3-ASR GGUF file"),
        );
        let (engine_dir, vad_path) = dev_engine_and_vad();
        let probe_ogg = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("provider-probe.ogg");

        // 1. Prewarm model under an active recording hold (simulates background load while recording)
        let hold1 = ModelHoldGuard::acquire_with_delay(Duration::from_millis(120), None).unwrap();
        let t_pre = Instant::now();
        let post_gen = prewarm_blocking(&engine_dir, &vad_path, "qwen3-asr-0.6b-q4_k_m", &model_file)
            .expect("prewarm should succeed");
        assert!(post_gen.is_none(), "active hold must defer idle unload");
        println!("prewarm_blocking: {} ms", t_pre.elapsed().as_millis());

        // Hold exceeds idle delay -> model must STAY loaded during long recordings.
        tokio::time::sleep(Duration::from_millis(180)).await;
        assert!(
            native_state().lock().unwrap().asr.is_some(),
            "model must remain resident while recording hold is active"
        );

        // 2. Subsequent transcribe hits warm cache using committed provider-probe.ogg
        let vocab = vec!["VoiceX".to_string()];
        let t_run = Instant::now();
        let text = transcribe_file_blocking_with_cache(
            &engine_dir,
            &vad_path,
            "qwen3-asr-0.6b-q4_k_m",
            &model_file,
            &probe_ogg,
            None,
            &vocab,
            &CancellationToken::new(),
        )
        .expect("warm cached transcribe should succeed");
        println!(
            "warm provider-probe.ogg ({} ms): {text}",
            t_run.elapsed().as_millis()
        );
        assert!(!text.trim().is_empty());

        // 3. Synthetic background noise WAV with hotwords -> rejected by VAD before ASR!
        let tmp = tempfile::tempdir().unwrap();
        let noise_wav = tmp.path().join("fan_noise.wav");
        let mut seed: u32 = 0xdead_beef;
        let pcm_bytes: Vec<u8> = (0..48_000)
            .flat_map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let unit = ((seed >> 8) as f32 / ((1u32 << 24) as f32)) * 2.0 - 1.0;
                ((unit * 0.02 * 32767.0) as i16).to_le_bytes()
            })
            .collect();
        let wav_path = crate::audio::write_temp_wav(16_000, 1, &pcm_bytes).unwrap();
        std::fs::copy(&wav_path, &noise_wav).unwrap();
        let _ = std::fs::remove_file(&wav_path);

        let err = transcribe_file_blocking_with_cache(
            &engine_dir,
            &vad_path,
            "qwen3-asr-0.6b-q4_k_m",
            &model_file,
            &noise_wav,
            Some("zh"),
            &vocab,
            &CancellationToken::new(),
        )
        .expect_err("background noise WAV must be rejected by Silero VAD");
        println!("fan_noise.wav rejected cleanly: {err}");
        assert!(super::super::protocol::is_empty_asr_result_message(
            &err.to_string()
        ));

        // 4. Pre-cancelled transcription stops immediately without running inference.
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let cancel_err = transcribe_file_blocking_with_cache(
            &engine_dir,
            &vad_path,
            "qwen3-asr-0.6b-q4_k_m",
            &model_file,
            &probe_ogg,
            None,
            &vocab,
            &cancelled,
        )
        .expect_err("cancelled transcription must return cancellation error");
        assert!(cancel_err.to_string().contains(CANCELLED_MESSAGE));

        // 5. Warm prewarm hit followed by immediate cancel (dropping hold without transcribing)
        //    must still schedule idle unload and release the model once idle delay elapses.
        drop(hold1);
        let hold2 = ModelHoldGuard::acquire_with_delay(Duration::from_millis(120), None).unwrap();
        let _ = prewarm_blocking(&engine_dir, &vad_path, "qwen3-asr-0.6b-q4_k_m", &model_file)
            .expect("second warm prewarm should succeed");
        drop(hold2);
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert!(
            native_state().lock().unwrap().asr.is_none(),
            "model must auto-unload after warm prewarm hold is released"
        );

        // 6. Reload and invoke shutdown_before_exit() so process exit never triggers Metal GGML_ASSERT.
        let _hold3 = ModelHoldGuard::acquire_with_delay(Duration::from_secs(60), None).unwrap();
        let _ = prewarm_blocking(&engine_dir, &vad_path, "qwen3-asr-0.6b-q4_k_m", &model_file)
            .expect("reload before shutdown test should succeed");
        shutdown_before_exit();
        assert!(native_state().lock().unwrap().asr.is_none());
        assert!(native_state().lock().unwrap().vad.is_none());
    }
}
