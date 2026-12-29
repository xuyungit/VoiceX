//! Minimal C ABI of the two pinned 2.0.1 distributions. All native objects
//! stay on one synthesis thread, including destruction and library unload.
use super::models::*;
use crate::asr::{
    model_download::copy_verified,
    model_manager::{LeaseGuard, LocalModel},
};
use libloading::Library;
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    path::Path,
    ptr,
};
use tokio_util::sync::CancellationToken;

pub(super) const LIBRARY: &str = if cfg!(windows) {
    "neutts.dll"
} else {
    "libneutts.dylib"
};

type Handle = *mut c_void;
type Str = *const c_char;
type Callback = unsafe extern "C" fn(*const f32, usize, Handle) -> c_int;
#[repr(C)]
struct Options {
    threads: c_int,
    data: Str,
    neural_engine: c_int,
    telemetry: c_int,
    reserved: [c_int; 4],
}
macro_rules! api {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)+) => {
        struct Api {
            $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)+
            _library: Library,
        }
        impl Api {
            unsafe fn bind(lib: Library) -> Result<Self, String> {
                // The table owns the library for the lifetime of every symbol.
                Ok(Self {
                    $($name: *unsafe {
                        lib.get(concat!("neutts_", stringify!($name), "\0").as_bytes())
                    }.map_err(|e| e.to_string())?,)+
                    _library: lib,
                })
            }
        }
    }
}

api! {
    version: fn() -> Str;
    last_error: fn() -> Str;
    options_default: fn() -> Options;
    model_open: fn(Str, Str, *const Options, *mut Handle) -> c_int;
    model_close: fn(Handle);
    voice_open: fn(Handle, Str, Str, Str, *mut Handle) -> c_int;
    voice_close: fn(Handle);
    synthesize_stream: fn(Handle, Handle, Str, Str, u64, Callback, Handle, *mut Handle) -> c_int;
    audio_cut_short: fn(Handle) -> c_int;
    audio_free: fn(Handle);
}

impl Api {
    fn load(manager: &Models, lease: &LeaseGuard<Package>) -> Result<Self, String> {
        let spec = Models::model(RUNTIME)?
            .installed_files()
            .iter()
            .find(|f| f.name == LIBRARY)
            .ok_or("Missing NeuTTS library entry")?;
        let file = manager.directory(RUNTIME).join(&spec.name);
        if !file.is_absolute() || !supported() {
            return Err("Unsupported NeuTTS runtime".into());
        }
        // The installed receipt checks size only. Verify the executable itself
        // against the embedded digest at every cold load, before any code runs.
        if !file
            .symlink_metadata()
            .map_err(|e| e.to_string())?
            .is_file()
        {
            lease.mark_corrupt()?;
            return Err("model_corrupt".into());
        }
        let input = std::fs::File::open(&file).map_err(|e| e.to_string())?;
        if let Err(e) = copy_verified(spec, &input, std::io::sink(), &CancellationToken::new()) {
            if e.kind() == std::io::ErrorKind::InvalidData {
                lease.mark_corrupt()?;
                return Err("model_corrupt".into());
            }
            return Err(e.to_string());
        }
        // SAFETY: absolute, verified library with the pinned ABI. The lease
        // prevents removal or replacement until after native objects unload.
        // LOAD_LIBRARY_SEARCH_SYSTEM32 restricts the DLL's system dependencies.
        let api = unsafe {
            #[cfg(windows)]
            let lib = libloading::os::windows::Library::load_with_flags(&file, 0x00000800)
                .map(Library::from);
            #[cfg(not(windows))]
            let lib = Library::new(&file);
            Self::bind(lib.map_err(|e| e.to_string())?)?
        };
        let version = unsafe { CStr::from_ptr((api.version)()) };
        if version.to_bytes() != Package::catalog().engine.version.as_bytes() {
            return Err("NeuTTS library version mismatch".into());
        }
        Ok(api)
    }

    fn check(&self, status: c_int) -> Result<(), String> {
        if status == 0 {
            return Ok(());
        }
        let error = unsafe { CStr::from_ptr((self.last_error)()) };
        Err(format!("NeuTTS: {}", error.to_string_lossy()))
    }
}
fn string(s: &str) -> Result<CString, String> {
    CString::new(s).map_err(|_| "Unexpected NUL in NeuTTS input".into())
}
fn path(p: &Path) -> Result<CString, String> {
    string(p.to_str().ok_or("NeuTTS paths must be UTF-8")?)
}
struct Stream<'a> {
    push: &'a mut dyn FnMut(&[f32]) -> bool,
    stopped: bool,
    failed: bool,
    frames: usize,
}
unsafe extern "C" fn deliver(p: *const f32, n: usize, ctx: Handle) -> c_int {
    // SAFETY: synchronous callback on the calling thread. Samples are borrowed
    // only while this call is active; Rust panics must never cross the ABI.
    let out = unsafe { &mut *ctx.cast::<Stream<'_>>() };
    if n == 0 {
        return 1;
    }
    if p.is_null() || n > 30 * 24_000 {
        out.failed = true;
        return 0;
    }
    let samples = unsafe { std::slice::from_raw_parts(p, n) };
    out.frames += n;
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (out.push)(samples))) {
        Ok(true) => 1,
        Ok(false) => {
            out.stopped = true;
            0
        }
        Err(_) => {
            out.failed = true;
            0
        }
    }
}
pub(super) struct Session {
    api: Api,
    model: Handle,
    voices: Vec<(&'static Voice, Handle)>,
    pub selection: Selection,
    _leases: Vec<LeaseGuard<Package>>,
}
impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            for (_, v) in self.voices.drain(..) {
                (self.api.voice_close)(v)
            }
            (self.api.model_close)(self.model);
        }
    }
}
impl Session {
    pub fn open(m: &Models, sel: &Selection) -> Result<Self, String> {
        let leases = sel
            .required()?
            .into_iter()
            .map(|id| m.acquire(Models::model(id)?))
            .collect::<Result<Vec<_>, String>>()?;
        let transcripts: serde_json::Value = serde_json::from_slice(
            &std::fs::read(m.directory(RUNTIME).join("voices.json")).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        let api = Api::load(m, &leases[0])?;
        let data = path(&match sel.language()? {
            "ja" => m.directory(DICTIONARY),
            "zh" => m.directory("zh"),
            _ => m.directory(RUNTIME),
        })?;
        let base = m.directory(BASE);
        let backbone = path(&base.join("neutts-backbone-q8_0.gguf"))?;
        let decoder = path(&base.join("neutts-decoder-q8_0.gguf"))?;
        let mut options = unsafe { (api.options_default)() };
        options.threads = 2;
        options.data = data.as_ptr();
        options.neural_engine = 2;
        options.telemetry = 0;
        let mut model = ptr::null_mut();
        api.check(unsafe {
            (api.model_open)(backbone.as_ptr(), decoder.as_ptr(), &options, &mut model)
        })?;
        let mut session = Self {
            api,
            model,
            voices: Vec::new(),
            selection: sel.clone(),
            _leases: leases,
        };
        session.add(m, &sel.main, &transcripts)?;
        if sel.dual_active() {
            session.add(m, &sel.english, &transcripts)?
        }
        Ok(session)
    }
    fn add(&mut self, m: &Models, id: &str, transcripts: &serde_json::Value) -> Result<(), String> {
        let (lang, v) = voice(id)?;
        let file = path(&m.directory(lang).join(format!("{}.mtv", v.id)))?;
        let transcript = string(
            transcripts[id]["transcript"]
                .as_str()
                .ok_or("Missing NeuTTS voice transcript")?,
        )?;
        let lang = string(lang)?;
        let mut handle = ptr::null_mut();
        self.api.check(unsafe {
            (self.api.voice_open)(
                self.model,
                file.as_ptr(),
                transcript.as_ptr(),
                lang.as_ptr(),
                &mut handle,
            )
        })?;
        self.voices.push((v, handle));
        Ok(())
    }
    pub fn speak(
        &self,
        english: bool,
        text: &str,
        mut push: impl FnMut(&[f32]) -> bool,
    ) -> Result<bool, String> {
        let &(v, handle) = self
            .voices
            .get(usize::from(english))
            .ok_or("Missing English voice")?;
        let lang = string(voice(&v.id)?.0)?;
        let text = string(text)?;
        let mut out = Stream {
            push: &mut push,
            stopped: false,
            failed: false,
            frames: 0,
        };
        let mut audio = ptr::null_mut();
        let status = unsafe {
            (self.api.synthesize_stream)(
                self.model,
                handle,
                text.as_ptr(),
                lang.as_ptr(),
                0,
                deliver,
                ptr::from_mut(&mut out).cast(),
                &mut audio,
            )
        };
        let result = self.api.check(status);
        let short = !audio.is_null() && unsafe { (self.api.audio_cut_short)(audio) != 0 };
        if !audio.is_null() {
            unsafe { (self.api.audio_free)(audio) }
        }
        if out.failed {
            return Err("NeuTTS audio callback failed".into());
        }
        if out.stopped {
            return Ok(false);
        }
        result?;
        if short {
            return Err("NeuTTS reached its 30 second limit".into());
        }
        if out.frames == 0 {
            return Err("NeuTTS returned no audio".into());
        }
        Ok(true)
    }
}
