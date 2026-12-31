//! Read-only history actions. Only the database worker resolves recording paths
//! and credentials. Closing the dialog drops the receiver and cancels the call.
use crate::{
    asr::{self, Service},
    i18n::tr,
    polish, runtime,
};
use std::path::PathBuf;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use voicex_core::{gesture::ProcessingIntent, llm, settings::AppSettings, storage::Database};

#[derive(Clone)]
pub enum Action {
    Translate(String),
    Retry {
        id: String,
        service: Service,
        llm: Option<String>,
    },
}
pub struct Output {
    pub transcript: Option<(String, String)>,
    pub correction: Option<(String, String)>,
    pub text: String,
    pub warning: Option<String>,
}
pub struct Request {
    pub action: Action,
    pub reply: oneshot::Sender<Result<Output, String>>,
}
impl Request {
    pub fn start(self, db: Option<&Database>, bus: crate::Bus) {
        let Self { action, mut reply } = self;
        if reply.is_closed() {
            return;
        }
        let task = match db
            .ok_or_else(|| tr("无法读取设置").to_owned())
            .and_then(|db| prepare(db, action))
        {
            Ok(task) => task,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        runtime::spawn(async move {
            let cancel = CancellationToken::new();
            let _guard = cancel.clone().drop_guard();
            tokio::select! {
                biased;
                _=reply.closed()=>(),
                result=crate::connection_check::AsrCall::new(&task.settings, Some(&bus)).run(task.run(cancel, &bus))=>{ let _=reply.send(result); }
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
        Action::Retry {
            id,
            service,
            llm: llm_key,
        } => {
            let path = db
                .history_recording(&id)
                .map_err(|_| tr("找不到这条记录的录音").to_string())?;
            let row = db.history_record(&id).map_err(|e| e.to_string())?;
            settings.asr_provider_type = match service {
                Service::Volcengine => "volcengine",
                Service::Qwen => "qwen",
                Service::Local => "transcribe-local",
                Service::Provider(e) => e.id(),
            }
            .into();
            asr::providers::validate_shared_key(&settings)?;
            let intent = if row.mode.starts_with("translate_en") {
                ProcessingIntent::TranslateEn
            } else {
                ProcessingIntent::Assistant
            };
            if let Some(key) = llm_key.as_deref().filter(|key| *key != "task") {
                let provider = if let Some((id, provider)) = key
                    .strip_prefix("connection:")
                    .and_then(|key| key.split_once('/'))
                {
                    settings.bind(&voicex_core::settings::services::llm_slot(provider), id)?;
                    provider
                } else {
                    key
                };
                llm::validate_llm_provider_key(&settings, provider)?;
                settings = llm::settings_for_llm_key(&settings, provider).into_owned();
                settings.services.tasks.clear();
            }
            let recent = if llm_key.is_some()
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
                correct: llm_key.is_some(),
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
                    service: Service::Qwen,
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
                    service: Service::Local,
                    llm: None,
                },
            )
        };
        assert!(
            prepare(
                &db,
                Action::Retry {
                    id: id.clone(),
                    service: Service::Local,
                    llm: Some("custom:removed".into()),
                }
            )
            .is_err_and(|e| e.contains("removed"))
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
