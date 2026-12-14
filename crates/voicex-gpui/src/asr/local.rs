//! Host bindings for the original managed model catalogues. All paths are
//! relative to the isolated Lab root or to the signed application bundle.
use super::model_manager::{LocalModel, ModelManager, Status};
pub use super::model_manager::{ModelStatus, Phase};
use super::{
    managed_models::{ManagedModels, Source},
    providers::Engine,
    transcribe_models::{TranscribeModels, TranscribeSource},
};
use crate::{Bus, Event, runtime};
use std::path::{Path, PathBuf};

pub struct Update {
    pub engine: Engine,
    pub result: Result<Vec<ModelStatus>, String>,
}
fn report<S>(bus: &Bus, engine: Engine, status: Status<S>) {
    let result = if !status.supported {
        Err("当前系统不支持此本地引擎".into())
    } else if !status.engine_available {
        Err("未找到本地识别引擎，请检查 Lab 运行包".into())
    } else {
        Ok(status.models)
    };
    let _ = bus.try_send(Event::Models(Update { engine, result }));
}

pub fn init(root: &Path, resources: PathBuf, bus: Bus) -> Result<(), String> {
    let models = root.join("models");
    let tx = bus.clone();
    TranscribeModels::with_events(
        models.join("transcribe-cpp"),
        resources,
        Default::default(),
        super::transcribe_models::catalog().models.first(),
        move |status| report(&tx, Engine::Transcribe, status),
    )
    .install_global()?;
    if super::managed_models::supported() {
        let path = std::env::current_exe()
            .map_err(|e| e.to_string())?
            .with_file_name("qwen-asr");
        ManagedModels::with_events(
            models.join("qwen3-asr"),
            path,
            Default::default(),
            None,
            move |status| report(&bus, Engine::QwenLocal, status),
        )
        .install_global()?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
pub enum Action {
    Refresh,
    Download(bool),
    Pause,
    Remove(bool),
}

async fn apply<M: LocalModel>(
    bus: &Bus,
    engine: Engine,
    service: &ModelManager<M>,
    id: &str,
    action: Action,
    source: M::Source,
) -> Result<(), String> {
    match action {
        Action::Refresh => report(bus, engine, service.status()?),
        Action::Download(_) => service.start(id, source, false).await?,
        Action::Pause => service.pause(id).await?,
        Action::Remove(partial) => service.remove(id, partial)?,
    }
    Ok(())
}
pub fn request(bus: Bus, engine: Engine, id: String, action: Action) {
    runtime::spawn(async move {
        let hf = action == Action::Download(true);
        let result = async {
            match engine {
                Engine::Transcribe => {
                    apply(
                        &bus,
                        engine,
                        TranscribeModels::global()?,
                        &id,
                        action,
                        if hf {
                            TranscribeSource::Huggingface
                        } else {
                            TranscribeSource::HfMirror
                        },
                    )
                    .await
                }
                Engine::QwenLocal => {
                    apply(
                        &bus,
                        engine,
                        ManagedModels::global()?,
                        &id,
                        action,
                        if hf {
                            Source::Huggingface
                        } else {
                            Source::Modelscope
                        },
                    )
                    .await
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
pub fn bundled(id: &str) -> bool {
    TranscribeModels::global().is_ok_and(|s| s.bundled(id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr::{self, batch, providers::Profile};
    #[tokio::test]
    #[ignore = "loads bundled transcribe.cpp, Silero and Q4 with the fixed speech sample"]
    async fn bundled_q4_is_read_only_and_recognizes_the_probe_in_an_isolated_lab() {
        let temp = tempfile::tempdir().unwrap();
        let (bus, _) = async_channel::unbounded();
        let resources =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/release/transcribe-cpp");
        init(temp.path(), resources, bus).unwrap();
        let manager = TranscribeModels::global().unwrap();
        let id = asr::transcribe_models::default_model();
        assert!(manager.bundled(&id));
        assert!(
            manager
                .status()
                .unwrap()
                .models
                .iter()
                .any(|m| m.id == id && m.installed)
        );
        assert!(manager.remove(&id, false).is_err());
        assert!(manager.start(&id, Default::default(), false).await.is_err());
        let mut settings = asr::AppSettings::default();
        let profile = Profile::read(Engine::Transcribe, &settings);
        let (tx, rx) = tokio::sync::oneshot::channel();
        asr::Sample {
            change: asr::Change::Provider(profile.clone()),
            reply: tx,
        }
        .start(Some(&settings), |_| panic!());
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
            realtime: None,
            cancel: Default::default(),
        }
        .start(bus, Some(&settings), None);
        let event = events.recv().await.unwrap();
        asr::transcribe_local_client::shutdown_before_exit();
        assert!(
            matches!(event,Event::BatchDone(21,t) if !t.model.is_empty() && !t.text.trim().is_empty() && t.duration_ms>0)
        );
        assert!(!temp.path().join("models/transcribe-cpp").join(id).exists());
    }
}
