//! transcribe.cpp v0.6 ABI, VAD segmentation and Qwen inference extracted
//! from v0.23.0 transcribe_local_client. All handles belong to one worker.
//! Rc prevents sharing sessions across threads. A callback guard clears its
//! borrowed cancellation flag before either its context or session is dropped.
use super::{Cancel, Error, Model};
use libloading::Library;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_double, c_float, c_int, c_void};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;
/// Maximum CPU thread count on x86_64 CPU backends. Keeping it at 4 avoids spilling
/// onto E-cores on hybrid Intel CPUs where 8 threads is measurably slower.
const CPU_MAX_THREADS: c_int = 4;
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
type FnModelLoadFile = unsafe extern "C" fn(
    *const c_char,
    *const TranscribeModelLoadParams,
    *mut *mut c_void,
) -> c_int;
type FnModelFree = unsafe extern "C" fn(*mut c_void);
type FnModelBackend = unsafe extern "C" fn(*const c_void) -> *const c_char;
type FnSessionInit =
    unsafe extern "C" fn(*mut c_void, *const TranscribeSessionParams, *mut *mut c_void) -> c_int;
type FnSessionFree = unsafe extern "C" fn(*mut c_void);
type FnRun =
    unsafe extern "C" fn(*mut c_void, *const c_float, c_int, *const TranscribeRunParams) -> c_int;
type FnFullText = unsafe extern "C" fn(*const c_void) -> *const c_char;
type FnAbortCallback = unsafe extern "C" fn(*mut c_void) -> bool;
type FnSetAbortCallback = unsafe extern "C" fn(*mut c_void, Option<FnAbortCallback>, *mut c_void);

type FnVadSessionParamsInit = unsafe extern "C" fn(*mut TranscribeVadSessionParams);
type FnVadParamsInit = unsafe extern "C" fn(*mut TranscribeVadParams);
type FnVadResultInit = unsafe extern "C" fn(*mut TranscribeVadResult);
type FnVadSegmentInit = unsafe extern "C" fn(*mut TranscribeVadSegment);
type FnVadSessionInit =
    unsafe extern "C" fn(*mut c_void, *const TranscribeVadSessionParams, *mut *mut c_void) -> c_int;
type FnVadSessionFree = unsafe extern "C" fn(*mut c_void);
type FnVadSetAbortCallback =
    unsafe extern "C" fn(*mut c_void, Option<FnAbortCallback>, *mut c_void);
type FnVadRun =
    unsafe extern "C" fn(*mut c_void, *const c_float, c_int, *const TranscribeVadParams) -> c_int;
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
struct CachedVad {
    path: PathBuf,
    session: *mut c_void,
    model: *mut c_void,
    api: Rc<TranscribeApi>,
}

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

    session: *mut c_void,
    model: *mut c_void,
    api: Rc<TranscribeApi>,
}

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
struct AbortContext {
    cancel: Cancel,
}

unsafe extern "C" fn abort_callback_trampoline(user_data: *mut c_void) -> bool {
    if user_data.is_null() {
        return false;
    }
    let ctx = unsafe { &*(user_data as *const AbortContext) };
    ctx.cancel.is_cancelled()
}

struct VadAbortGuard<'a> {
    api: &'a TranscribeApi,
    session: *mut c_void,
}

impl<'a> VadAbortGuard<'a> {
    fn install(api: &'a TranscribeApi, session: *mut c_void, ctx: &'a AbortContext) -> Self {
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
    fn install(api: &'a TranscribeApi, session: *mut c_void, ctx: &'a AbortContext) -> Self {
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
impl TranscribeApi {
    fn load(engine_dir: &Path) -> Result<Self, String> {
        let lib_path = engine_dir.join(if cfg!(windows) {
            "transcribe.dll"
        } else {
            "libtranscribe.dylib"
        });
        let lib = load_library(&lib_path)?;
        unsafe {
            macro_rules! sym {
                ($name:literal, $ty:ty) => {{
                    *lib.get::<$ty>($name).map_err(|e| {
                        format!("Missing symbol {}: {e}", String::from_utf8_lossy($name))
                    })?
                }};
            }
            let api = Self {
                version: sym!(b"transcribe_version\0", FnVersion),
                status_string: sym!(b"transcribe_status_string\0", FnStatusString),
                abi_struct_size: sym!(b"transcribe_abi_struct_size\0", FnAbiStructSize),
                init_backends: sym!(b"transcribe_init_backends\0", FnInitBackends),
                model_load_params_init: sym!(
                    b"transcribe_model_load_params_init\0",
                    FnModelLoadParamsInit
                ),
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
                vad_session_params_init: sym!(
                    b"transcribe_vad_session_params_init\0",
                    FnVadSessionParamsInit
                ),
                vad_params_init: sym!(b"transcribe_vad_params_init\0", FnVadParamsInit),
                vad_result_init: sym!(b"transcribe_vad_result_init\0", FnVadResultInit),
                vad_segment_init: sym!(b"transcribe_vad_segment_init\0", FnVadSegmentInit),
                vad_session_init: sym!(b"transcribe_vad_session_init\0", FnVadSessionInit),
                vad_session_free: sym!(b"transcribe_vad_session_free\0", FnVadSessionFree),
                vad_set_abort_callback: sym!(
                    b"transcribe_vad_set_abort_callback\0",
                    FnVadSetAbortCallback
                ),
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
    unsafe { Library::new(path).map_err(|e| format!("Failed to load `{}`: {e}", path.display())) }
}

fn ensure_vad_loaded(
    api: &Rc<TranscribeApi>,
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
    cancel: &Cancel,
) -> Result<Vec<(usize, usize)>, Error> {
    if pcm.is_empty() {
        return Ok(Vec::new());
    }
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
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

    if rc == TRANSCRIBE_ERR_ABORTED || cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    if rc != 0 {
        return Err(Error::Engine(format!(
            "transcribe_vad_run failed ({rc}): {}",
            api.status_text(rc)
        )));
    }

    let mut result = unsafe { std::mem::zeroed::<TranscribeVadResult>() };
    unsafe { (api.vad_result_init)(&mut result) };
    let rc = unsafe { (api.vad_get_result)(vad.session, &mut result) };
    if rc != 0 {
        return Err(Error::Engine(format!(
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
            return Err(Error::Engine(format!(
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
    api: &Rc<TranscribeApi>,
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

        session: sess_ptr,
        model: model_ptr,
        api: api.clone(),
    });
    Ok(true)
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
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

pub(super) struct Engine {
    native: NativeState,
    api: Rc<TranscribeApi>,
    root: PathBuf,
}
impl Engine {
    pub fn load(root: &Path) -> Result<Self, Error> {
        let api = Rc::new(TranscribeApi::load(root).map_err(Error::Engine)?);
        let mut native = NativeState::default();
        ensure_vad_loaded(&api, &mut native, &root.join("silero-vad-v6.2-F32.gguf"))
            .map_err(Error::Engine)?;
        Ok(Self {
            native,
            api,
            root: root.into(),
        })
    }

    pub fn unload(&mut self) {
        self.native.asr = None;
    }

    pub fn transcribe(
        &mut self,
        model: &Model,
        pcm: &[f32],
        cancel: &Cancel,
    ) -> Result<String, Error> {
        let api = &self.api;
        let segments = detect_speech_segments(api, self.native.vad.as_ref().unwrap(), pcm, cancel)?;
        let chunks = plan_speech_chunks(&segments, MAX_CHUNK_SAMPLES, MAX_SINGLE_SEGMENT_SAMPLES);
        if chunks.is_empty() {
            return Err(Error::NoSpeech);
        }
        cancel.check()?;
        ensure_asr_loaded(
            api,
            &mut self.native,
            &model.id,
            &self.root.join(&model.files[0].name),
        )
        .map_err(Error::Engine)?;
        cancel.check()?;
        let cached = self.native.asr.as_ref().unwrap();
        let mut run_params = unsafe { std::mem::zeroed::<TranscribeRunParams>() };
        unsafe { (api.run_params_init)(&mut run_params) };
        run_params.language = c"zh".as_ptr();
        let abort_ctx = AbortContext {
            cancel: cancel.clone(),
        };
        let _abort_guard = AsrAbortGuard::install(api, cached.session, &abort_ctx);
        let mut parts = Vec::with_capacity(chunks.len());
        for (start, end) in chunks {
            cancel.check()?;
            let segment = &pcm[start..end];
            let rc = unsafe {
                (api.run)(
                    cached.session,
                    segment.as_ptr(),
                    segment.len() as c_int,
                    &run_params,
                )
            };
            if rc == TRANSCRIBE_ERR_ABORTED || cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            if rc != 0 {
                return Err(Error::Engine(api.status_text(rc)));
            }
            let text = unsafe { cstr_to_string((api.full_text)(cached.session)) };
            if !text.trim().is_empty() {
                parts.push(text.trim().to_owned());
            }
        }
        let result = join_chunk_transcripts(&parts);
        if result.is_empty() {
            return Err(Error::NoSpeech);
        }
        Ok(result)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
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
            vec![
                (0, 25 * 16_000),
                (25 * 16_000, 50 * 16_000),
                (50 * 16_000, 65 * 16_000)
            ]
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
}
