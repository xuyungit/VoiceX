//! A language selects one shared download. Only weights survive a session.
use super::{
    AsrError, AsrEvent, IdleCache,
    model_download::copy_verified,
    model_manager::{Catalog, Engine, LocalModel, ModelFile, ModelInfo, ModelManager},
    transcribe_models::TranscribeSource,
};
use serde::Deserialize;
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
    sync::{Mutex, OnceLock},
    time::Instant,
};
use tinyasr::{Event, Word};
use tokio::sync::mpsc::Receiver;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Deserialize)]
pub struct Language {
    pub code: String,
    pub zh: String,
    pub en: String,
}

#[derive(Deserialize)]
struct Pack {
    model: ModelFile,
    languages: Vec<Language>,
}

#[derive(Deserialize)]
struct Manifest {
    revision: String,
    version: String,
    vad: ModelFile,
    packs: Vec<Pack>,
}

#[derive(Clone)]
pub struct Spec {
    id: String,
    label: String,
    revision: String,
    files: [ModelFile; 2],
    languages: Vec<Language>,
}

impl LocalModel for Spec {
    type Source = TranscribeSource;
    const EVENT: &'static str = "tinyasr:updated";
    const PREFERENCE_ERROR: &'static str = "TinyASR download preference";

    fn catalog() -> &'static Catalog<Self> {
        static CATALOG: OnceLock<Catalog<Spec>> = OnceLock::new();
        CATALOG.get_or_init(|| {
            let m: Manifest =
                serde_json::from_str(include_str!("../../../../assets/config/asr/tinyasr.json"))
                    .expect("TinyASR catalog");
            let models = m
                .packs
                .into_iter()
                .map(|pack| {
                    let id = pack
                        .model
                        .name
                        .strip_suffix(".tzf.gz")
                        .expect("TinyASR model")
                        .to_owned();
                    Spec {
                        label: format!("TinyASR · {id}"),
                        id,
                        revision: m.revision.clone(),
                        files: [pack.model, m.vad.clone()],
                        languages: pack.languages,
                    }
                })
                .collect();
            Catalog {
                engine: Engine { version: m.version },
                models,
            }
        })
    }

    fn supported() -> bool {
        true
    }
    fn engine_available(_: &Path) -> bool {
        true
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
        self.files.iter().map(|f| f.bytes).sum()
    }
    fn url(&self, source: Self::Source, file: &ModelFile) -> String {
        let host = match source {
            TranscribeSource::HfMirror => "hf-mirror.com",
            TranscribeSource::Huggingface => "huggingface.co",
        };
        format!(
            "https://{host}/TelegramMessenger/TinyASR/resolve/{}/models/{}",
            self.revision, file.name
        )
    }
    fn evict(id: &str) {
        let mut cache = CACHE.lock().unwrap();
        if cache.weights.idle.as_ref().is_some_and(|(_, w)| w.id == id) {
            cache.weights.take();
        }
    }
}

pub type Models = ModelManager<Spec>;
static GLOBAL: OnceLock<Models> = OnceLock::new();
impl Models {
    pub fn install_global(self) -> Result<(), String> {
        GLOBAL
            .set(self)
            .map_err(|_| "TinyASR already initialized".into())
    }
    pub fn global() -> Result<&'static Self, String> {
        GLOBAL.get().ok_or_else(|| "TinyASR is unavailable".into())
    }
}

pub fn languages() -> impl Iterator<Item = &'static Language> {
    Spec::catalog().models.iter().flat_map(|s| &s.languages)
}

fn spec(language: &str) -> Result<&'static Spec, String> {
    Spec::catalog()
        .models
        .iter()
        .find(|s| s.languages.iter().any(|l| l.code == language))
        .ok_or_else(|| "unknown_model".into())
}

pub fn package(language: &str) -> Option<&'static str> {
    spec(language).ok().map(|s| s.id.as_str())
}

pub fn check_ready(language: &str) -> Result<(), String> {
    Models::global()?.check_ready(&spec(language)?.id)
}

pub fn message(error: &str) -> &'static str {
    match error {
        "model_not_installed" => "请先在「模型与服务」中下载所选语言的 TinyASR 模型。",
        "unknown_model" => "请重新选择 TinyASR 识别语言。",
        "model_corrupt" => "TinyASR 文件校验失败，请重新下载模型。",
        "model_in_use" => "TinyASR 模型正在更新，请稍后重试。",
        _ => "TinyASR 识别失败，请检查本地模型或切换识别服务。",
    }
}

// Keep the verified gzip files on disk. Decode the exact bytes that passed
// verification, without creating an unverified sidecar in the installation.
fn read_model(path: &Path, file: &ModelFile, token: &CancellationToken) -> io::Result<Vec<u8>> {
    let mut compressed = Vec::with_capacity(file.bytes as usize);
    copy_verified(
        file,
        File::open(path.join(&file.name))?,
        &mut compressed,
        token,
    )?;
    let mut bytes = Vec::new();
    flate2::read::GzDecoder::new(compressed.as_slice()).read_to_end(&mut bytes)?;
    Ok(bytes)
}

struct Weights {
    id: &'static str,
    model: tinyasr::Models,
}

impl Weights {
    fn load(spec: &'static Spec, path: &Path, token: &CancellationToken) -> io::Result<Self> {
        let mut model = tinyasr::Models::load(tinyasr::Files {
            asr: &read_model(path, &spec.files[0], token)?,
            vad: &read_model(path, &spec.files[1], token)?,
        })
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        model.set_threads(4);
        Ok(Self {
            id: &spec.id,
            model,
        })
    }
}

static SESSION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
struct Retention {
    selected: Option<&'static str>,
    weights: IdleCache<Weights>,
}

static CACHE: Mutex<Retention> = Mutex::new(Retention {
    selected: None,
    weights: IdleCache {
        minutes: None,
        idle: None,
        timer: None,
    },
});

fn unload_idle() {
    let expired = CACHE.lock().unwrap().weights.expire(Instant::now());
    drop(expired);
}

pub fn set_retention(selection: Option<(&str, u16)>) {
    let selected = selection.and_then(|(lang, _)| package(lang));
    let minutes = selection.map(|(_, m)| m);
    let mut cache = CACHE.lock().unwrap();
    if cache.selected == selected && cache.weights.minutes == minutes {
        return;
    }
    cache.selected = selected;
    cache.weights.minutes = minutes;
    if cache
        .weights
        .idle
        .as_ref()
        .is_some_and(|(_, w)| Some(w.id) != selected)
    {
        let stale = cache.weights.take();
        drop(cache);
        drop(stale);
    } else {
        cache.weights.reschedule(unload_idle);
    }
}

#[derive(Default)]
struct Transcript {
    text: String,
    committed: usize,
}

impl Transcript {
    fn append(&mut self, words: Vec<Word>) {
        for word in words {
            if !word.join && !self.text.is_empty() {
                self.text.push(' ');
            }
            self.text.push_str(&word.text);
        }
    }

    // Fold a push as one HUD update. A Commit can be followed immediately
    // by the replacement Partial for the remainder of the sentence.
    fn update(&mut self, events: Vec<Event>) -> bool {
        let mut changed = false;
        for event in events {
            match event {
                Event::Commit(words) => {
                    self.text.truncate(self.committed);
                    self.append(words);
                    self.committed = self.text.len();
                }
                Event::Replace(words) => {
                    self.text.clear();
                    self.append(words);
                    self.committed = self.text.len();
                }
                Event::Partial { open, tail } => {
                    self.text.truncate(self.committed);
                    self.append(open);
                    self.append(tail);
                }
                Event::Eou { .. } => continue,
            }
            changed = true;
        }
        changed
    }
}

pub(super) async fn stream(
    language: String,
    hotwords: Vec<String>,
    rate: u32,
    channels: u16,
    mut rx: Receiver<Vec<u8>>,
    cancel: CancellationToken,
    on_event: impl Fn(AsrEvent) + Send + 'static,
) -> Result<(), AsrError> {
    if channels != 1 || rate == 0 {
        return Err(AsrError::ProtocolError("TinyASR requires mono PCM".into()));
    }
    let token = cancel.child_token();
    let _guard = token.clone().drop_guard();
    let permit = tokio::select! {
        biased;
        _ = token.cancelled() => return Ok(()),
        guard = SESSION.lock() => guard,
    };
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let _permit = permit;
        if token.is_cancelled() {
            return Ok(());
        }
        let spec = spec(&language)?;
        let manager = Models::global()?;
        let lease = manager.acquire(spec)?;
        let cached = CACHE.lock().unwrap().weights.take();
        let weights = match cached.filter(|w| w.id == spec.id) {
            Some(w) => w,
            None => match Weights::load(spec, &manager.directory(&spec.id), &token) {
                Ok(w) => w,
                Err(_) if token.is_cancelled() => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                    log::warn!("TinyASR: {e}");
                    lease.mark_corrupt()?;
                    return Err("model_corrupt".into());
                }
                Err(e) => return Err(e.to_string()),
            },
        };
        let mut session =
            tinyasr::Session::new(&weights.model, &language, tinyasr::Options::default())?;
        if !hotwords.is_empty() {
            let phrases = hotwords.iter().map(String::as_str).collect::<Vec<_>>();
            session.set_context_phrases(&phrases, tinyasr::DEFAULT_CONTEXT_SCORE);
        }
        drop(hotwords);
        let mut transcript = Transcript::default();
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
                transcript.update(session.finish());
                transcript.text.truncate(transcript.committed);
                // An empty final also supersedes any speculative file transcript.
                if !token.is_cancelled() {
                    on_event(AsrEvent::committed(transcript.text));
                }
                break;
            };
            let samples = super::pcm::resampled_pcm16(&frame, rate, tinyasr::SAMPLE_RATE)
                .map(|s| s as f32 / 32768.)
                .collect::<Vec<_>>();
            if transcript.update(session.push(&samples)) && !token.is_cancelled() {
                on_event(AsrEvent::interim(
                    transcript.text.clone(),
                    transcript.committed,
                ));
            }
        }
        drop(session);
        let mut cache = CACHE.lock().unwrap();
        // A history request or a settings change during inference must not retain another pack.
        if cache.selected == Some(weights.id) {
            cache.weights.idle = Some((Instant::now(), weights));
            cache.weights.reschedule(unload_idle);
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
    fn language_variants_share_packages_but_have_distinct_codes() {
        let catalog = Spec::catalog();
        assert_eq!(catalog.engine.version, tinyasr::version().to_string());
        let mut codes = std::collections::HashSet::new();
        for pack in &catalog.models {
            for lang in &pack.languages {
                assert!(codes.insert(&lang.code));
                assert_eq!(package(&lang.code), Some(pack.id.as_str()));
            }
        }
        assert_eq!(package("zh-Hant"), Some("zh"));
        assert_eq!(package("zh-Hant"), package("zh-Hans"));
        assert_eq!(package("de"), Some("fr-de"));
        assert_eq!(package("fr"), package("de"));
        assert_eq!(package("auto"), None);
    }

    #[test]
    fn partial_replaces_only_the_draft_and_commit_uses_utf8_bytes() {
        let word = |text: &str, join| Word {
            text: text.into(),
            join,
            start: 0.,
            end: 1.,
        };
        let mut t = Transcript::default();
        t.update(vec![Event::Partial {
            open: vec![word("旧", true)],
            tail: vec![],
        }]);
        t.update(vec![
            Event::Commit(vec![word("你好", true)]),
            Event::Partial {
                open: vec![word("，", true)],
                tail: vec![word("world", false)],
            },
        ]);
        assert_eq!(t.text, "你好， world");
        assert_eq!(t.committed, "你好".len());
        t.update(vec![Event::Commit(vec![word("世界。", true)])]);
        assert_eq!(t.text, "你好世界。");
        assert_eq!(t.committed, t.text.len());
    }
}
