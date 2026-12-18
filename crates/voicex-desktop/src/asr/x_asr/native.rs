//! Minimal C ABI from sherpa-onnx v2.0.4, sherpa-onnx/c-api/c-api.h.
//! The manifest pins both runtime binaries. Review these layouts on upgrades.
use super::{ModelFile, hotwords::Vocabulary};
use libloading::Library;
use std::{
    ffi::{CStr, CString, c_char, c_void},
    fs::File,
    io,
    path::Path,
};
use tokio_util::sync::CancellationToken;

type Str = *const c_char;
type Handle = *const c_void;
#[repr(C)]
#[derive(Default)]
struct ModelConfig {
    encoder: Str,
    decoder: Str,
    joiner: Str,
    paraformer: [Str; 2],
    zipformer2_ctc: Str,
    tokens: Str,
    num_threads: i32,
    provider: Str,
    debug: i32,
    model_type: Str,
    modeling_unit: Str,
    bpe_vocab: Str,
    tokens_buf: Str,
    tokens_buf_size: i32,
    nemo_ctc: Str,
    tone_ctc: Str,
    kaldi: Str,
}

#[repr(C)]
#[derive(Default)]
struct FstConfig {
    graph: Str,
    max_active: i32,
}

#[repr(C)]
#[derive(Default)]
struct Config {
    sample_rate: i32,
    feature_dim: i32,
    model: ModelConfig,
    decoding_method: Str,
    max_active_paths: i32,
    enable_endpoint: i32,
    endpoint_rules: [f32; 3],
    hotwords_file: Str,
    hotwords_score: f32,
    fst: FstConfig,
    rule_fsts: Str,
    rule_fars: Str,
    blank_penalty: f32,
    hotwords_buf: Str,
    hotwords_buf_size: i32,
    homophone_replacer: [Str; 3],
}

// Only access the first field of the C result, which is owned by the library.
#[repr(C)]
struct ResultPrefix {
    text: Str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Options {
    pub threads: u8,
    pub paths: u8,
}

pub(super) struct Recognizer {
    pub options: Options,
    vocabulary: Vocabulary,
    create_with_hotwords: unsafe extern "C" fn(Handle, Str) -> Handle,
    handle: Handle,
    destroy: unsafe extern "C" fn(Handle),
    create_stream: unsafe extern "C" fn(Handle) -> Handle,
    destroy_stream: unsafe extern "C" fn(Handle),
    accept: unsafe extern "C" fn(Handle, i32, *const f32, i32),
    ready: unsafe extern "C" fn(Handle, Handle) -> i32,
    decode: unsafe extern "C" fn(Handle, Handle),
    finish: unsafe extern "C" fn(Handle),
    result: unsafe extern "C" fn(Handle, Handle) -> *const ResultPrefix,
    free_result: unsafe extern "C" fn(*const ResultPrefix),
    _api: Library,
    _runtime: Library,
}

// The CPU recognizer has no thread affinity. Exclusive ownership moves between
// blocking workers only after its stream and all result snapshots are gone.
unsafe impl Send for Recognizer {}

impl Drop for Recognizer {
    fn drop(&mut self) {
        unsafe { (self.destroy)(self.handle) }
    }
}

fn verify(dir: &Path, file: &ModelFile, cancel: &CancellationToken) -> io::Result<()> {
    let path = dir.join(&file.name);
    if !path.symlink_metadata()?.is_file() {
        return Err(io::Error::other(format!(
            "{}: expected a regular file",
            file.name
        )));
    }
    super::copy_verified(file, File::open(path)?, io::sink(), cancel)
}

fn library(path: &Path) -> Result<Library, libloading::Error> {
    // Restrict dependency lookup to the verified package and system libraries.
    #[cfg(windows)]
    unsafe {
        use libloading::os::windows::{
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, Library as WinLibrary,
        };
        WinLibrary::load_with_flags(
            path,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
        .map(Into::into)
    }
    #[cfg(not(windows))]
    unsafe {
        Library::new(path)
    }
}

impl Recognizer {
    pub(super) fn load(
        dir: &Path,
        files: &[ModelFile],
        options: Options,
        cancel: &CancellationToken,
    ) -> Result<Self, String> {
        if !matches!(options.threads, 1 | 2 | 4) || !matches!(options.paths, 2 | 4 | 8) {
            return Err("Invalid X-ASR CPU threads or search width".into());
        }
        // The fast model receipt checks only sizes. Recheck content before
        // executing native code or passing an ONNX graph to its parser.
        for file in files {
            verify(dir, file, cancel).map_err(|e| e.to_string())?;
        }
        let path = |name: &str| {
            CString::new(dir.join(name).to_str().ok_or("Invalid model path")?)
                .map_err(|e| e.to_string())
        };
        let encoder = path("encoder.int8.onnx")?;
        let decoder = path("decoder.onnx")?;
        let joiner = path("joiner.int8.onnx")?;
        let tokens = path("tokens.txt")?;
        let vocabulary = Vocabulary::new(
            &std::fs::read_to_string(dir.join("tokens.txt")).map_err(|e| e.to_string())?,
        );
        let config = Config {
            sample_rate: 16000,
            feature_dim: 80,
            model: ModelConfig {
                encoder: encoder.as_ptr(),
                decoder: decoder.as_ptr(),
                joiner: joiner.as_ptr(),
                tokens: tokens.as_ptr(),
                provider: c"cpu".as_ptr(),
                num_threads: options.threads.into(),
                ..Default::default()
            },
            decoding_method: c"modified_beam_search".as_ptr(),
            max_active_paths: options.paths.into(),
            ..Default::default()
        };
        let open = |name| {
            library(&dir.join(libloading::library_filename(name))).map_err(|e| e.to_string())
        };
        let runtime = open("onnxruntime")?;
        let api = open("sherpa-onnx-c-api")?;
        // Resolve every destructor before creating any owned object. Symbols
        // are valid until _api drops, followed by its ONNX dependency.
        unsafe {
            macro_rules! symbol {
                ($name:literal) => {
                    *api.get(concat!("SherpaOnnx", $name, "\0").as_bytes())
                        .map_err(|e| e.to_string())?
                };
            }
            let create: unsafe extern "C" fn(*const Config) -> Handle =
                symbol!("CreateOnlineRecognizer");
            let destroy = symbol!("DestroyOnlineRecognizer");
            let create_stream = symbol!("CreateOnlineStream");
            let create_with_hotwords = symbol!("CreateOnlineStreamWithHotwords");
            let destroy_stream = symbol!("DestroyOnlineStream");
            let accept = symbol!("OnlineStreamAcceptWaveform");
            let ready = symbol!("IsOnlineStreamReady");
            let decode = symbol!("DecodeOnlineStream");
            let finish = symbol!("OnlineStreamInputFinished");
            let result = symbol!("GetOnlineStreamResult");
            let free_result = symbol!("DestroyOnlineRecognizerResult");
            let handle = create(&config);
            if handle.is_null() {
                return Err("X-ASR initialization failed".into());
            }
            Ok(Self {
                options,
                vocabulary,
                create_with_hotwords,
                handle,
                destroy,
                create_stream,
                destroy_stream,
                accept,
                ready,
                decode,
                finish,
                result,
                free_result,
                _api: api,
                _runtime: runtime,
            })
        }
    }

    pub(super) fn start(&mut self, words: &[String], score: f32) -> Result<Stream<'_>, String> {
        let hotwords = self.vocabulary.encode(words, score)?;
        // The C API parses these tokens synchronously into a per-stream graph.
        let handle = match hotwords {
            Some(h) => unsafe { (self.create_with_hotwords)(self.handle, h.as_ptr()) },
            None => unsafe { (self.create_stream)(self.handle) },
        };
        if handle.is_null() {
            return Err("Cannot create X-ASR stream".into());
        }
        Ok(Stream {
            recognizer: self,
            handle,
        })
    }
}

pub(super) struct Stream<'a> {
    recognizer: &'a mut Recognizer,
    handle: Handle,
}
impl Drop for Stream<'_> {
    fn drop(&mut self) {
        unsafe { (self.recognizer.destroy_stream)(self.handle) }
    }
}

impl Stream<'_> {
    pub(super) fn accept(&mut self, samples: &[f32]) -> Result<Option<String>, String> {
        let r = &self.recognizer;
        unsafe {
            (r.accept)(self.handle, 16000, samples.as_ptr(), samples.len() as i32);
            if (r.ready)(r.handle, self.handle) == 0 {
                return Ok(None);
            }
        }
        self.decode().map(Some)
    }

    pub(super) fn finish(self) -> Result<String, String> {
        // Supply right context immediately, without a wall-clock delay.
        let silence = [0.0; 10560];
        unsafe {
            (self.recognizer.accept)(self.handle, 16000, silence.as_ptr(), silence.len() as i32);
            (self.recognizer.finish)(self.handle);
        }
        self.decode()
    }

    fn decode(&self) -> Result<String, String> {
        let r = &self.recognizer;
        unsafe {
            while (r.ready)(r.handle, self.handle) != 0 {
                (r.decode)(r.handle, self.handle);
            }
            let result = (r.result)(r.handle, self.handle);
            if result.is_null() {
                return Err("Missing X-ASR result".into());
            }
            let text = (*result).text;
            let value = if text.is_null() {
                Err("Missing X-ASR text".into())
            } else {
                CStr::from_ptr(text)
                    .to_str()
                    .map(|s| s.trim().to_owned())
                    .map_err(|e| e.to_string())
            };
            (r.free_result)(result);
            value
        }
    }
}
