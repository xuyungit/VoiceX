//! Host bindings for the original managed model catalogues. All paths are
//! relative to the selected profile or to the signed application bundle.
use super::model_manager::{LocalModel, ModelManager, Status};
pub use super::model_manager::{ModelStatus, Phase};
use super::{
    managed_models::{ManagedModels, Source},
    providers::Engine,
    qwen_mlx, tiny_asr,
    transcribe_models::{TranscribeModels, TranscribeSource},
    x_asr,
};
use crate::i18n::tr;
use crate::{Bus, Event, runtime};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Default)]
pub enum DownloadSource {
    #[default]
    Mirror,
    HuggingFace,
}

// Engines with fixed upstream URLs do not expose a mirror picker.
trait Sources: Copy + Default + PartialEq {
    const HUGGING_FACE: Option<Self>;
}
impl Sources for TranscribeSource {
    const HUGGING_FACE: Option<Self> = Some(Self::Huggingface);
}
impl Sources for Source {
    const HUGGING_FACE: Option<Self> = Some(Self::Huggingface);
}

impl Sources for () {
    const HUGGING_FACE: Option<Self> = None;
}
impl Sources for x_asr::Github {
    const HUGGING_FACE: Option<Self> = None;
}

pub struct Catalog {
    pub models: Vec<ModelStatus>,
    pub engine_version: String,
    pub engine_available: bool,
    pub source: DownloadSource,
}

impl Catalog {
    pub fn model(&self, engine: Engine, choice: &str) -> Option<&ModelStatus> {
        let id = engine.package_id(choice)?;
        self.models.iter().find(|m| m.id == id)
    }
}

pub struct Update {
    pub engine: Engine,
    pub result: Result<Catalog, String>,
}
fn report<S: Sources>(bus: &Bus, engine: Engine, status: Status<S>) {
    let result = if !status.supported {
        Err(tr("当前系统不支持此本地引擎").into())
    } else {
        Ok(Catalog {
            models: status.models,
            engine_version: status.engine_version,
            engine_available: status.engine_available,
            source: if Some(status.source) == S::HUGGING_FACE {
                DownloadSource::HuggingFace
            } else {
                DownloadSource::Mirror
            },
        })
    };
    let _ = bus.try_send(Event::Models(Update { engine, result }));
}

pub fn init(models: &Path, resources: PathBuf, bus: Bus) -> Result<(), String> {
    let gate = crate::updates::GATE.clone();
    let tx = bus.clone();
    TranscribeModels::with_events(
        models.join("transcribe-cpp"),
        resources,
        gate.clone(),
        super::transcribe_models::catalog().models.first(),
        move |status| report(&tx, Engine::Transcribe, status),
    )
    .install_global()?;
    if qwen_mlx::supported() {
        let tx = bus.clone();
        let root = models.join("qwen-mlx");
        qwen_mlx::Models::with_events(root.clone(), root, gate.clone(), None, move |status| {
            report(&tx, Engine::QwenMlx, status)
        })
        .install_global()?;
    }
    {
        let tx = bus.clone();
        let root = models.join("tinyasr");
        tiny_asr::Models::with_events(root.clone(), root, gate.clone(), None, move |status| {
            report(&tx, Engine::TinyAsr, status)
        })
        .install_global()?;
    }
    if x_asr::supported() {
        let tx = bus.clone();
        let root = models.join("x-asr");
        x_asr::Models::with_events(root.clone(), root, gate.clone(), None, move |status| {
            report(&tx, Engine::XAsr, status)
        })
        .install_global()?;
    }
    if super::managed_models::supported() {
        let path = std::env::current_exe()
            .map_err(|e| e.to_string())?
            .with_file_name("qwen-asr");
        ManagedModels::with_events(models.join("qwen3-asr"), path, gate, None, move |status| {
            report(&bus, Engine::QwenLocal, status)
        })
        .install_global()?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
pub enum Action {
    Refresh,
    Download {
        source: DownloadSource,
        restart: bool,
    },
    Pause,
    Remove(bool),
}

async fn apply<M: LocalModel>(
    bus: &Bus,
    engine: Engine,
    service: &'static ModelManager<M>,
    id: &str,
    action: Action,
) -> Result<(), String>
where
    M::Source: Sources,
{
    match action {
        Action::Refresh => report(
            bus,
            engine,
            runtime::blocking(move || service.status()).await?,
        ),
        Action::Download { source, restart } => {
            let source = match source {
                DownloadSource::Mirror => M::Source::default(),
                DownloadSource::HuggingFace => {
                    M::Source::HUGGING_FACE.ok_or("Unsupported download source")?
                }
            };
            service.start(id, source, restart).await?
        }
        Action::Pause => service.pause(id).await?,
        Action::Remove(partial) => {
            let id = id.to_owned();
            runtime::blocking(move || service.remove(&id, partial)).await?;
        }
    }
    Ok(())
}
pub fn request(bus: Bus, engine: Engine, id: String, action: Action) {
    runtime::spawn(async move {
        let result = async {
            match engine {
                Engine::Transcribe => {
                    apply(&bus, engine, TranscribeModels::global()?, &id, action).await
                }
                Engine::QwenMlx => {
                    apply(&bus, engine, qwen_mlx::Models::global()?, &id, action).await
                }
                Engine::TinyAsr => {
                    apply(&bus, engine, tiny_asr::Models::global()?, &id, action).await
                }
                Engine::XAsr => apply(&bus, engine, x_asr::Models::global()?, &id, action).await,
                Engine::QwenLocal => {
                    apply(&bus, engine, ManagedModels::global()?, &id, action).await
                }
                _ => Ok(()),
            }
        }
        .await;
        if let Err(e) = result {
            let _ = bus.try_send(Event::Models(Update {
                engine,
                result: Err(e),
            }));
        }
    });
}
pub fn installed(engine: Engine) -> bool {
    fn any<M: LocalModel>(manager: &ModelManager<M>) -> bool {
        manager
            .cached_status()
            .is_ok_and(|s| s.engine_available && s.models.iter().any(|m| m.installed))
    }
    match engine {
        Engine::Transcribe => TranscribeModels::global().is_ok_and(any),
        Engine::QwenLocal => ManagedModels::global().is_ok_and(any),
        Engine::QwenMlx => qwen_mlx::Models::global().is_ok_and(any),
        Engine::TinyAsr => tiny_asr::Models::global().is_ok_and(any),
        Engine::XAsr => x_asr::Models::global().is_ok_and(any),
        _ => false,
    }
}

pub fn bundled(id: &str) -> bool {
    TranscribeModels::global().is_ok_and(|s| s.bundled(id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr::{self, batch, providers::Profile};
    #[tokio::test]
    #[ignore = "requires VOICEX_MLX_TEST_ROOT with a managed MLX installation"]
    async fn mlx_sample_cancel_and_retry() {
        use asr::{Realtime, file_stream};
        use tokio_util::sync::CancellationToken;
        let root = PathBuf::from(std::env::var_os("VOICEX_MLX_TEST_ROOT").unwrap());
        qwen_mlx::Models::open(root.clone(), root)
            .unwrap()
            .install_global()
            .unwrap();
        let mut settings = asr::AppSettings::default();
        let mut profile = Profile::read(Engine::QwenMlx, &settings);
        assert_eq!(profile.dictionary, Some(false));
        let matched = Engine::QwenMlx
            .fields()
            .iter()
            .find(|f| f.id == "qwen_mlx_matched_only")
            .unwrap();
        assert!(profile.disabled(matched));
        profile.dictionary = Some(true);
        assert!(!profile.disabled(matched));
        settings.dictionary_text = "引擎\n热词\n流式识别".into();
        profile
            .values
            .insert("qwen_mlx_refresh_ms".into(), "200".into());
        profile
            .values
            .insert("qwen_mlx_rollback_tokens".into(), "8".into());
        profile.clone().apply(&mut settings).unwrap();
        assert_eq!(settings.qwen_mlx_rollback_tokens, 8);
        assert_eq!(settings.qwen_mlx_refresh_ms, 200);
        let prefs = asr::Preferences::from(&settings);
        assert!(prefs.streaming() && prefs.preflight_error().is_none());
        assert!(prefs.active_model.contains("MLX"));
        let (reply, rx) = tokio::sync::oneshot::channel();
        asr::Sample {
            change: asr::Change::Provider(profile),
            reply,
        }
        .start(Some(&settings), None);
        let probe = rx.await.unwrap().unwrap();
        assert!(!probe.trim().is_empty());
        let pcm = crate::ogg_decoder::decode_ogg_opus(
            std::io::Cursor::new(file_stream::PROBE_AUDIO),
            opusic_c::SampleRate::Hz16000,
            || false,
        )
        .unwrap();
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        tx.send(pcm.clone()).await.unwrap();
        tokio::time::timeout(
            std::time::Duration::from_secs(15),
            Realtime::new(&settings, None).stream(16000, rx, cancel.clone(), move |event| {
                assert!(!event.is_final);
                stop.cancel();
            }),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(cancel.is_cancelled() && tx.is_closed());

        settings.qwen_mlx_matched_only = true;
        let cancel = CancellationToken::new();
        let (out, mut events) = tokio::sync::mpsc::unbounded_channel();
        Realtime::new(&settings, None)
            .stream(
                16000,
                file_stream::feed(pcm, 65, cancel.clone()),
                cancel,
                move |event| out.send(event).unwrap(),
            )
            .await
            .unwrap();
        let mut pending = false;
        let mut confirmed = None;
        while let Some(event) = events.recv().await {
            if event.is_final {
                assert!(pending && !event.text.is_empty() && events.is_empty());
                assert_eq!(confirmed.as_deref(), Some(event.text.as_str()));
                return;
            }
            // The built-in probe is shorter than one audio block.
            if event.committed_len > 0 {
                assert_eq!(event.committed_len, event.text.len());
                assert!(confirmed.replace(event.text).is_none());
            } else {
                assert!(confirmed.is_none());
                pending |= !event.text.is_empty();
            }
        }
        panic!("expected one final transcript after retry");
    }

    #[tokio::test]
    #[ignore = "downloads X-ASR and its native runtime in a temporary profile"]
    async fn x_asr_install_probe_stream_and_remove() {
        use asr::{Realtime, file_stream};
        use std::sync::{Arc, Mutex};
        use tokio_util::sync::CancellationToken;
        let temp = tempfile::tempdir().unwrap();
        let (bus, events) = async_channel::unbounded();
        init(temp.path(), temp.path().into(), bus).unwrap();
        let manager = x_asr::Models::global().unwrap();
        let mut settings = asr::AppSettings::default();
        let profile = Profile::read(Engine::XAsr, &settings);
        profile.clone().apply(&mut settings).unwrap();
        x_asr::set_retention(Some(settings.x_asr_idle_minutes));
        let prefs = asr::Preferences::from(&settings);
        assert!(prefs.preflight_error().is_some());
        if let Some(dir) = std::env::var_os("LAB_X_ASR_ARCHIVES") {
            let stage = manager.staging(x_asr::ID);
            std::fs::create_dir_all(&stage).unwrap();
            for f in x_asr::Spec::catalog().models[0].info().files {
                std::fs::copy(Path::new(&dir).join(&f.name), stage.join(&f.name)).unwrap();
            }
        }
        manager
            .start(x_asr::ID, x_asr::Github, false)
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(300), async {
            loop {
                if let Event::Models(update) = events.recv().await.unwrap() {
                    let catalog = update.result.unwrap();
                    let m = &catalog.models[0];
                    assert!(m.error.is_none(), "{:?}", m.error);
                    if m.phase == Phase::Ready {
                        break;
                    }
                }
            }
        })
        .await
        .unwrap();
        assert!(prefs.preflight_error().is_none());
        let (tx, rx) = tokio::sync::oneshot::channel();
        asr::Sample {
            change: asr::Change::Provider(profile),
            reply: tx,
        }
        .start(Some(&settings), None);
        let probe = rx.await.unwrap().unwrap();
        assert!(!probe.trim().is_empty());
        let pcm = crate::ogg_decoder::decode_ogg_opus(
            std::io::Cursor::new(file_stream::PROBE_AUDIO),
            opusic_c::SampleRate::Hz16000,
            || false,
        )
        .unwrap();
        // Cancel while the sender is still open. A subsequent stream must
        // start with fresh audio state even when the recognizer stays warm.
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let (tx, rx) = tokio::sync::mpsc::channel(64);
        for chunk in pcm.chunks(3200).take(64) {
            tx.try_send(chunk.to_vec()).unwrap();
        }
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            Realtime::new(&settings, None).stream(16000, rx, cancel.clone(), move |e| {
                assert!(!e.is_final);
                stop.cancel();
            }),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(cancel.is_cancelled());
        drop(tx);

        let cancel = CancellationToken::new();
        let received = Arc::new(Mutex::new(Vec::new()));
        let out = received.clone();
        Realtime::new(&settings, None)
            .stream(
                16000,
                file_stream::feed(pcm, 0, cancel.clone()),
                cancel,
                move |e| out.lock().unwrap().push(e),
            )
            .await
            .unwrap();
        let events = received.lock().unwrap();
        assert!(events.iter().any(|e| !e.is_final && !e.text.is_empty()));
        assert_eq!(events.iter().filter(|e| e.is_final).count(), 1);
        assert_eq!(events.last().unwrap().text, probe);
        eprintln!("X-ASR: {} events, {probe}", events.len());
        x_asr::set_retention(None);
        manager.remove(x_asr::ID, false).unwrap();
        assert!(prefs.preflight_error().is_some());
        assert!(!manager.directory(x_asr::ID).exists());
    }

    #[test]
    fn runtime_without_weights_uses_the_managed_installation() {
        use asr::{
            stage_files,
            transcribe_models::{catalog, main_library_name},
        };
        let temp = tempfile::tempdir().unwrap();
        let engine = temp.path().join("runtime");
        std::fs::create_dir(&engine).unwrap();
        std::fs::write(engine.join(main_library_name()), []).unwrap();
        let spec = &catalog().models[0];
        let root = temp.path().join("models");
        let open = || {
            TranscribeModels::with_events(
                root.clone(),
                engine.clone(),
                Default::default(),
                Some(spec),
                |_| {},
            )
        };
        let manager = open();
        let status = manager.status().unwrap();
        assert!(status.engine_available && !status.models[0].installed);
        assert!(!manager.bundled(&spec.id));
        assert_eq!(
            manager.check_ready(&spec.id).unwrap_err(),
            "model_not_installed"
        );
        // Use the original sparse fixtures. No network or inference here.
        stage_files(&manager.staging(&spec.id), &spec.files);
        manager.publish(spec).unwrap();
        drop(manager);
        let reopened = open();
        assert!(reopened.status().unwrap().models[0].installed);
        let lease = reopened.lease(&spec.id).unwrap();
        assert!(lease.model_file.starts_with(&root));
        drop(lease);
        reopened.remove(&spec.id, false).unwrap();
        assert!(!reopened.status().unwrap().models[0].installed);
    }

    #[tokio::test]
    #[ignore = "loads transcribe.cpp, Silero and a real Q4 with the fixed speech sample"]
    async fn bundled_q4_or_managed_install_recognizes_the_probe_in_an_isolated_lab() {
        let temp = tempfile::tempdir().unwrap();
        let (bus, events) = async_channel::unbounded();
        let target = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target"));
        let unbundled = std::env::var_os("LAB_TEST_UNBUNDLED_RUNTIME");
        let resources = unbundled.as_ref().map(PathBuf::from).unwrap_or_else(|| {
            target.join(if cfg!(target_os = "macos") {
                "VoiceX Lab.app/Contents/Resources/transcribe-cpp"
            } else {
                "VoiceX Lab/transcribe-cpp"
            })
        });
        init(temp.path(), resources, bus).unwrap();
        let manager = TranscribeModels::global().unwrap();
        let spec = &asr::transcribe_models::catalog().models[0];
        let id = spec.id.clone();
        let managed = !manager.bundled(&id);
        if unbundled.is_some() {
            assert!(managed);
        }
        if managed {
            assert_eq!(manager.check_ready(&id).unwrap_err(), "model_not_installed");
            // A complete staged download exercises the real rehash and installation
            // path without a network request. Only the temporary copy is managed.
            let stage = manager.staging(&id);
            std::fs::create_dir_all(&stage).unwrap();
            let model = std::env::var_os("LAB_MODEL").expect("set LAB_MODEL to the Q4 GGUF file");
            let [file] = spec.files.as_slice() else {
                panic!("expected a single Q4 GGUF file");
            };
            assert_eq!(
                std::fs::copy(model, stage.join(&file.name)).unwrap(),
                file.bytes
            );
            manager
                .start(&id, TranscribeSource::Huggingface, false)
                .await
                .unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(30), async {
                while let Ok(Event::Models(u)) = events.recv().await {
                    let catalog = u.result.unwrap();
                    let m = &catalog.models[0];
                    assert!(m.error.is_none(), "{:?}", m.error);
                    if m.phase == Phase::Ready {
                        assert!(catalog.source == DownloadSource::HuggingFace);
                        break;
                    }
                }
            })
            .await
            .unwrap();
        } else {
            assert!(manager.remove(&id, false).is_err());
            assert!(manager.start(&id, Default::default(), false).await.is_err());
        }
        manager.check_ready(&id).unwrap();
        let mut settings = asr::AppSettings::default();
        let profile = Profile::read(Engine::Transcribe, &settings);
        let (tx, rx) = tokio::sync::oneshot::channel();
        asr::Sample {
            change: asr::Change::Provider(profile.clone()),
            reply: tx,
        }
        .start(Some(&settings), None);
        let sample = rx.await.unwrap().unwrap();
        assert!(!sample.trim().is_empty());

        // The microphone path gets decoded PCM and goes through the batch worker.
        profile.apply(&mut settings).unwrap();
        let bytes = crate::ogg_decoder::decode_ogg_opus(
            std::io::Cursor::new(asr::file_stream::PROBE_AUDIO),
            opusic_c::SampleRate::Hz16000,
            || false,
        )
        .unwrap();
        let samples: Vec<_> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(i16::from_le_bytes)
            .collect();
        let mut audio = voicex_core::local_asr::Audio::new(16000).unwrap();
        audio.append(&samples).unwrap();
        let (bus, events) = async_channel::unbounded();
        batch::Request {
            id: 21,
            route: asr::Preferences::from(&settings).route,
            audio,
            opus: None,
            realtime: None,
            cancel: Default::default(),
        }
        .start(bus, Some(&settings), None);
        let event = events.recv().await.unwrap();
        let Event::BatchDone(21, t) = event else {
            panic!("missing batch result")
        };
        assert!(!t.model.is_empty() && !t.text.trim().is_empty() && t.duration_ms > 0);

        // Exercise the same stored Opus file and read-only retry request as History.
        let db = voicex_core::storage::Database::open(temp.path()).unwrap();
        db.save_settings(&settings).unwrap();
        let (request, pending) = crate::audio::archive::pair(db.recordings_dir().to_owned());
        let mut writer = request.start(16000);
        writer.append(&samples);
        writer.finish();
        let mut row = voicex_core::local_asr::dictation_record(t.text, t.duration_ms, t.model);
        pending.attach(&mut row).unwrap();
        let row_id = row.id.clone();
        db.persist_record(row).unwrap();
        let (reply, rx) = tokio::sync::oneshot::channel();
        crate::history_task::Request::Run {
            action: crate::history_task::Action::Retry {
                id: row_id,
                asr: asr::retry::Selection {
                    service: asr::Service::Provider(Engine::Transcribe),
                    account: None,
                    model: settings.transcribe_local_model.clone(),
                    batch: true,
                },
                llm: None,
            },
            reply,
        }
        .start(Some(&db), async_channel::unbounded().0);
        let retry = rx.await.unwrap();
        asr::transcribe_local_client::shutdown_before_exit();
        let result = retry.unwrap();
        assert!(!result.text.trim().is_empty() && result.transcript.is_some());
        assert_eq!(db.get_history(2, 0).unwrap().len(), 1);
        assert_eq!(manager.directory(&id).exists(), managed);
    }
}
