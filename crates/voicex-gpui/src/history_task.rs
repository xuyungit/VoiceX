//! Read-only history actions. Only the database worker resolves recording paths
//! and credentials. Closing the dialog drops the receiver and cancels the call.
use crate::{
    asr::{self, retry::Selection},
    i18n::tr,
    polish, runtime,
};
use std::path::PathBuf;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use voicex_core::{
    gesture::ProcessingIntent,
    llm,
    settings::{
        AppSettings,
        services::{Model, Task as ModelTask},
    },
    storage::Database,
};

pub struct Provider<T> {
    pub label: String,
    pub models: Vec<(String, T)>,
    pub selected: Option<usize>,
}

#[derive(Default)]
pub struct Choices<T> {
    pub providers: Vec<Provider<T>>,
    pub selected: Option<usize>,
}

impl<T> Choices<T> {
    pub fn ordered(
        mut groups: Vec<(crate::shell::services::ProviderOrder, bool, Provider<T>)>,
    ) -> Self {
        groups.sort_by(|a, b| a.0.cmp(&b.0));
        Self {
            selected: groups.iter().position(|(_, current, _)| *current),
            providers: groups
                .into_iter()
                .map(|(_, _, provider)| provider)
                .collect(),
        }
    }

    pub fn current(&self) -> Option<&T> {
        let provider = self.providers.get(self.selected?)?;
        Some(&provider.models[provider.selected?].1)
    }
}

pub struct Options {
    pub asr: Choices<Selection>,
    pub llm: Choices<Model>,
}

pub fn intent(mode: &str) -> ProcessingIntent {
    if mode.starts_with(voicex_core::storage::HISTORY_MODE_TRANSLATE_PREFIX) {
        ProcessingIntent::TranslateEn
    } else {
        ProcessingIntent::Assistant
    }
}

pub enum Action {
    Translate(String),
    Retry {
        id: String,
        asr: Selection,
        llm: Option<Box<Model>>,
    },
}
pub struct Output {
    pub transcript: Option<(String, String)>,
    pub correction: Option<(String, String)>,
    pub text: String,
    pub warning: Option<String>,
}
pub enum Request {
    Options(ModelTask, oneshot::Sender<Result<Options, String>>),
    Run {
        action: Action,
        reply: oneshot::Sender<Result<Output, String>>,
    },
}
impl Request {
    pub fn start(self, db: Option<&Database>, bus: crate::Bus) {
        let db = db.ok_or_else(|| tr("无法读取设置").to_owned());
        let (action, mut reply) = match self {
            Self::Options(task, reply) => {
                let settings = db.and_then(|db| {
                    let s = db.get_settings().map_err(|e| e.to_string())?;
                    let cached = polish::catalog::cached_models(db)?;
                    Ok((s, cached))
                });
                runtime::spawn_blocking(move || {
                    if !reply.is_closed() {
                        let _ = reply.send(settings.and_then(|(s, cached)| {
                            Ok(Options {
                                asr: asr::retry::choices(&s)?,
                                llm: polish::history_models(&s, task, &cached)?,
                            })
                        }));
                    }
                });
                return;
            }
            Self::Run { action, reply } => (action, reply),
        };
        if reply.is_closed() {
            return;
        }
        let task = match db.and_then(|db| prepare(db, action)) {
            Ok(task) => task,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        runtime::spawn(async move {
            let cancel = CancellationToken::new();
            let _guard = cancel.clone().drop_guard();
            let call = crate::connection_check::AsrCall::new(&task.settings, Some(&bus));
            // Keep the large transcription future out of the task-local and
            // select wrappers. Together they can exhaust a Tokio worker's stack.
            let request = Box::pin(task.run(cancel, &bus));
            tokio::select! {
                biased;
                _ = reply.closed() => (),
                result = call.run(request) => { let _ = reply.send(result); }
            }
        });
    }
}
struct Task {
    settings: AppSettings,
    text: String,
    recording: Option<(PathBuf, i64)>,
    intent: ProcessingIntent,
    correct: bool,
    recent: Vec<String>,
}
fn prepare(db: &Database, action: Action) -> Result<Task, String> {
    let mut settings = db.get_settings().map_err(|e| e.to_string())?;
    settings.localize_default_prompts();
    match action {
        Action::Translate(text) => {
            if text.trim().is_empty() {
                return Err(tr("没有可翻译的文字").into());
            }
            llm::validate_llm_provider_key(
                &*settings.task_settings(voicex_core::settings::services::Task::Translate)?,
                llm::LLM_PROVIDER_FOLLOW,
            )?;
            Ok(Task {
                settings,
                text,
                recording: None,
                intent: ProcessingIntent::TranslateEn,
                correct: true,
                recent: vec![],
            })
        }
        Action::Retry { id, asr, llm } => {
            let path = db
                .history_recording(&id)
                .map_err(|_| tr("找不到这条记录的录音").to_string())?;
            let row = db.history_record(&id).map_err(|e| e.to_string())?;
            asr.apply(&mut settings)?;
            let intent = intent(&row.mode);
            let correct = llm.is_some();
            if let Some(model) = llm {
                let task = llm::model_task(intent);
                settings.services.tasks.insert(task, *model);
                llm::validate_llm_provider_key(
                    &*settings.task_settings(task)?,
                    llm::LLM_PROVIDER_FOLLOW,
                )?;
            }
            let recent = if correct
                && intent == ProcessingIntent::Assistant
                && settings.enable_llm_history_context
            {
                llm::recent(db, llm::LLM_HISTORY_LIMIT)
            } else {
                vec![]
            };
            Ok(Task {
                settings,
                text: String::new(),
                recording: Some((path, row.duration_ms)),
                intent,
                correct,
                recent,
            })
        }
    }
}
impl Task {
    async fn run(mut self, cancel: CancellationToken, bus: &crate::Bus) -> Result<Output, String> {
        let s = &self.settings;
        let transcript = if let Some((path, duration_ms)) = self.recording {
            let mut cfg = asr::AsrConfig::from(s).into_history_retry();
            cfg.validate_for_recognition(asr::AsrPhase::Finalizing)
                .map_err(asr::failure_text)?;
            let timeout =
                asr::file_request::file_asr_timeout(cfg.provider_type, duration_ms.try_into().ok());
            let provider = cfg.provider_type;
            let result = asr::file_request::wait_for_file_asr(
                cancel.cancelled(),
                timeout,
                asr::transcribe_audio_path_detailed(&path, &mut cfg, cancel.clone()),
            )
            .await
            .ok_or_else(|| tr("请求超时，请重试").to_owned())?
            .map_err(|e| asr::display_error(provider, &e))?;
            if result.text.trim().is_empty() {
                return Err(tr("没有检测到语音").into());
            }
            self.text = result.text;
            Some((
                self.text.clone(),
                result
                    .model_name
                    .or_else(|| asr::model_name::ModelName::asr_model_from_config(&cfg))
                    .unwrap_or_default(),
            ))
        } else {
            None
        };
        let mut warning = None;
        let correction = if self.correct {
            match llm::history_request(s, &self.text, self.intent, self.recent)
                .await
                .inspect_err(|reason| {
                    crate::connection_check::llm_error(
                        bus,
                        s,
                        llm::model_task(self.intent),
                        *reason,
                    )
                }) {
                Ok(out) => Some(out),
                Err(reason) if transcript.is_some() => {
                    warning = Some(polish::notice(reason, self.intent));
                    None
                }
                Err(reason) => return Err(polish::notice(reason, self.intent)),
            }
        } else {
            None
        };
        let value = correction.as_ref().map_or(&self.text, |p| &p.0);
        let text = if self.intent == ProcessingIntent::Assistant {
            llm::post_process_history(s, value)
        } else {
            value.clone()
        };
        Ok(Output {
            transcript,
            correction,
            text,
            warning,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn local() -> Selection {
        Selection {
            service: asr::Service::Local,
            account: None,
            model: asr::transcribe_models::default_model(),
            batch: true,
        }
    }
    #[test]
    fn actions_require_valid_input_and_never_create_a_row() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path()).unwrap();
        assert!(prepare(&db, Action::Translate("  ".into())).is_err());
        assert!(
            prepare(
                &db,
                Action::Retry {
                    id: "missing".into(),
                    asr: local(),
                    llm: None
                }
            )
            .is_err()
        );
        let task = prepare(&db, Action::Translate("支座反力".into())).unwrap();
        assert!(task.recent.is_empty() && task.recording.is_none());
        assert!(
            runtime::block_on(task.run(CancellationToken::new(), &async_channel::unbounded().0))
                .is_err()
        );
        assert!(db.get_history(10, 0).unwrap().is_empty());
    }

    #[test]
    fn a_failed_dictation_can_be_retried_until_its_recording_is_deleted() {
        use crate::audio::archive;
        use voicex_core::storage::HistoryRecord;
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path()).unwrap();
        let (request, pending) = archive::pair(db.recordings_dir().to_owned());
        let mut writer = request.start(16000);
        writer.append(&[5; 1600]);
        writer.finish();
        let mut row =
            HistoryRecord::failed_asr("draft".into(), "assistant_raw", None, "offline".into());
        pending.attach(&mut row).unwrap();
        let id = row.id.clone();
        db.persist_record(row).unwrap();
        let retry = || {
            prepare(
                &db,
                Action::Retry {
                    id: id.clone(),
                    asr: local(),
                    llm: None,
                },
            )
        };
        assert!(
            prepare(
                &db,
                Action::Retry {
                    id: id.clone(),
                    asr: local(),
                    llm: Some(Box::new(Model {
                        account: "removed".into(),
                        provider: "custom:removed".into(),
                        ..Default::default()
                    })),
                }
            )
            .is_err()
        );
        let (path, _) = retry().unwrap().recording.unwrap();
        assert!(path.exists());
        assert_eq!(db.history_record(&id).unwrap().text, "draft");
        let device = db.get_or_create_device_id().unwrap();
        assert_eq!(
            db.get_local_usage_stats(&device)
                .unwrap()
                .total_recording_count,
            0
        );
        db.delete_history_record(&id).unwrap();
        assert!(!path.exists());
        assert!(retry().is_err());
    }
}
