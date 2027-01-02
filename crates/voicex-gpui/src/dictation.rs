//! No UI or audio callbacks on this thread. Recognition returns a candidate;
//! only the UI session owner may accept it and enqueue the database commit.
use crate::i18n::tr;
use crate::{Bus, Event, inputs, output, trace};
use crossbeam_channel::{RecvTimeoutError, Sender};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use voicex_core::sync_v2::store::{self, OverviewScope};
use voicex_core::{
    llm::{Polisher, Turn},
    local_asr::{Audio, Cancel, Recognizer},
    storage::{Database, HistoryRecord, HistoryRecordType, UsageStats},
};
pub enum Input {
    #[cfg(all(test, feature = "local-asr-integration"))]
    Mic(Audio),
    Cloud {
        text: String,
        duration_ms: i64,
        model: String,
    },
    File(PathBuf),
}
pub enum Job {
    Update(crate::updates::Request),
    Sync(crate::sync::Request),
    ReloadSync,
    Scope(OverviewScope),
    SetRecording(bool),
    AttachTargets,
    CopyLatest,
    Refresh,
    CaptureTarget,
    Deliver(u64, Box<HistoryRecord>, Cancel),
    Stream(crate::asr::Connection),
    Batch(crate::asr::batch::Request),
    Warm(
        u64,
        Option<
            tokio::sync::oneshot::Sender<
                Option<crate::asr::transcribe_local_client::ModelHoldGuard>,
            >,
        >,
    ),
    Recognize(Turn, Input),
    Save(Box<HistoryRecord>, Option<crate::audio::archive::Pending>),
    Read(crate::reading::Request),
    Voices(crate::reading::voices::Request, Sender<Job>),
    VoiceResult(crate::reading::voices::ResultMessage),
    #[cfg(target_os = "macos")]
    SystemVoices(Vec<crate::tts::TtsVoice>),
    ReadUsage(voicex_core::storage::TtsCounters),
    Style(&'static str),
    SetInput(inputs::Edit, Option<inputs::FormWrites>),
    Reveal(
        inputs::SecretKey,
        tokio::sync::oneshot::Sender<Option<String>>,
    ),
    CheckConnection(crate::connection_check::Request),
    SaveChecks(crate::connection_check::Snapshot),
    Provider(Box<crate::polish::Request>, Sender<Job>),
    CacheModels(crate::polish::catalog::Update),
    AsrSample(crate::asr::Sample),
    Delete(String),
    Library(crate::library::Request),
    HistoryTask(crate::history_task::Request),
    Quit,
}
pub struct History {
    pub committed: Option<String>,
    pub scope: OverviewScope,
    pub synced: bool,
    pub rows: Vec<HistoryRecord>,
    pub totals: UsageStats,
    pub local_comparison: Option<UsageStats>,
    pub weekly: Vec<voicex_core::storage::AppUsageStat>,
}

pub fn resources() -> anyhow::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let parent = exe
        .parent()
        .ok_or_else(|| anyhow::anyhow!("{}", tr("无法定位识别引擎")))?;
    #[cfg(target_os = "macos")]
    if parent.ends_with("Contents/MacOS") {
        return Ok(parent.parent().unwrap().join("Resources/transcribe-cpp"));
    }
    Ok(parent.join("transcribe-cpp"))
}

/// Probe the engine and VAD from this executable, then reopen a throwaway
/// database. Never initialize a user's model store, global shortcuts or sync.
pub fn check_package() -> anyhow::Result<()> {
    let runtime = resources()?;
    voicex_core::local_asr::verify_runtime(&runtime)?;
    let temp = tempfile::tempdir()?;
    let db = open_profile(temp.path())?;
    let mut settings = db.get_settings()?;
    let prefs = inputs::Settings::load(&settings, &db).map_err(anyhow::Error::msg)?;
    anyhow::ensure!(prefs.recordings.is_some() == crate::profile::DAILY);
    anyhow::ensure!(temp.path().join("voicex.db").is_file() == crate::profile::DAILY);
    if let Some(dir) = prefs.recordings {
        let (request, pending) = crate::audio::archive::pair(dir);
        let mut writer = request.start(16000);
        writer.append(&[7; 1600]);
        writer.finish();
        let mut row = voicex_core::local_asr::dictation_record("test".into(), 100, "local".into());
        pending.attach(&mut row)?;
        db.persist_record(row.clone())?;
        anyhow::ensure!(db.history_recording(&row.id)?.is_file());
    }
    settings.tts_summary_prompt_template = Some("Package {{DETAIL}}".to_owned());
    db.save_settings(&settings)?;
    db.close()?;
    let db = open_profile(temp.path())?;
    anyhow::ensure!(
        db.get_settings()?.tts_summary_prompt_template == settings.tts_summary_prompt_template
    );
    db.close()?;
    temp.close()?;
    Ok(())
}

fn open_profile(root: &Path) -> anyhow::Result<Database> {
    let dir = crate::profile::database_dir(root)?;
    Ok(Database::open(&dir)?)
}
fn snapshot(db: &Database, scope: OverviewScope) -> anyhow::Result<History> {
    let rows = db.history_page(50, 0, "", HistoryRecordType::All, None)?;
    let device = db.get_or_create_device_id()?;
    // A concurrent sync must not split the totals and their per-device comparison.
    let tx = db.connection().unchecked_transaction()?;
    let synced = store::active_space_in(&tx)?.is_some_and(|s| s.scope_config().enabled);
    let totals = store::get_overview_usage_stats_in(&tx, &device, scope)?;
    let local_comparison = (scope == OverviewScope::All)
        .then(|| store::get_overview_usage_stats_in(&tx, &device, OverviewScope::Local))
        .transpose()?;
    use voicex_core::{storage::AppUsageRange, sync_v2::store::get_app_usage_stats_scoped_in};
    let weekly = get_app_usage_stats_scoped_in(
        &tx,
        &device,
        scope,
        AppUsageRange::Week,
        chrono::Local::now().date_naive(),
    )?;
    tx.commit()?;
    Ok(History {
        committed: None,
        scope,
        synced,
        rows,
        totals,
        local_comparison,
        weekly,
    })
}

// Only the synthetic audio modes pass a newly allocated, empty tempdir here.
pub fn prepare_polish_fixture(root: &Path, port: u16, translate: bool) -> anyhow::Result<()> {
    let db = open_profile(root)?;
    let mut settings = db.get_settings()?;
    settings.enable_llm_correction = !translate;
    if translate {
        settings.translation_enabled = true;
        settings.translation_prompt_template = "Translate fixture".into();
    }
    settings.llm_provider_type = "openai".into();
    settings.llm_openai_base_url = format!("http://127.0.0.1:{port}/v1");
    settings.llm_openai_api_key = "test-only".into();
    settings.llm_openai_model = "fixture".into();
    db.save_settings(&settings)?;
    db.close()?;
    Ok(())
}

pub fn verify_fixture(root: &Path, injected: bool) -> anyhow::Result<()> {
    let db = open_profile(root)?;
    let history = snapshot(&db, OverviewScope::Local)?;
    let expected = std::env::var("LAB_EXPECT")?;
    anyhow::ensure!(
        !expected.is_empty()
            && history.rows.len() == 1
            && history.rows[0].text.contains(&expected)
            && history.rows[0].audio_path.is_none()
            && history.totals.total_recording_count == 1,
        "unexpected transcript or totals"
    );
    let row = &history.rows[0];
    if std::env::var_os("LAB_TEST_POLISH_PORT").is_some() {
        anyhow::ensure!(
            row.llm_invoked
                && history.totals.llm_correction_count == 1
                && row.llm_model_name.as_deref() == Some("OpenAI / fixture"),
            "missing LLM history metadata"
        );
        if let Ok(source) = std::env::var("LAB_EXPECT_ORIGINAL") {
            anyhow::ensure!(
                row.ai_correction_applied
                    && row
                        .original_text
                        .as_ref()
                        .is_some_and(|t| t.contains(&source)),
                "original transcript lost"
            );
        }
    }
    trace::mark(0, format!("history_mode {}", row.mode));
    anyhow::ensure!(
        row.target_app_key.is_some() == injected && row.target_app_platform.is_some() == injected,
        "unexpected injection target in history"
    );
    db.close()?;
    Ok(())
}
fn recognize(
    engine: &mut Option<Recognizer>,
    resources: &Path,
    input: Input,
    cancel: &Cancel,
) -> anyhow::Result<HistoryRecord> {
    let audio = match input {
        #[cfg(all(test, feature = "local-asr-integration"))]
        Input::Mic(audio) => audio,
        Input::Cloud {
            text,
            duration_ms,
            model,
        } => {
            return Ok(voicex_core::local_asr::dictation_record(
                text,
                duration_ms,
                model,
            ));
        }
        Input::File(path) => Audio::read_wav(&path)?,
    };
    if cancel.is_cancelled() {
        anyhow::bail!("{}", tr("听写已取消"));
    }
    if engine.is_none() {
        *engine = Some(Recognizer::load(resources)?);
    }
    Ok(engine.as_mut().unwrap().recognize(audio, cancel)?)
}
use voicex_core::settings::AppSettings;

// Keep one ordered processor for model generations, correction and injection.
// It never owns a DB connection. A slow provider cannot hold up preference,
// history, or secret requests on the database worker.
enum Process {
    Settings(Box<AppSettings>),
    Warm(u64),
    Recognize(Turn, Input, Vec<String>),
    Deliver(u64, Box<HistoryRecord>, Cancel),
}

fn process(
    tasks: crossbeam_channel::Receiver<Process>,
    mut settings: AppSettings,
    resources: PathBuf,
    bus: Bus,
) {
    let send = |event| {
        let _ = bus.try_send(event);
    };
    let mut polisher = Polisher::new(&settings);
    let mut engine: Option<Recognizer> = None;
    loop {
        match tasks.recv_timeout(Duration::from_secs(60)) {
            Err(RecvTimeoutError::Timeout) => {
                if let Some(engine) = &mut engine {
                    engine.unload();
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
            Ok(Process::Settings(next)) => {
                if next.replacement_rules != settings.replacement_rules {
                    polisher.update_rules(&next.replacement_rules);
                }
                settings = *next;
            }
            Ok(Process::Warm(id)) => polisher.warm(id, &settings, "recording_started"),
            Ok(Process::Deliver(id, mut row, cancel)) => {
                output::injection_stage(id, "worker");
                let result = output::deliver(id, &mut row, cancel, &(&settings).into());
                send(Event::Delivered(id, row, result));
            }
            Ok(Process::Recognize(turn, input, context)) => {
                let id = turn.id;
                let cancel = &turn.cancel;
                if cancel.is_cancelled() {
                    continue;
                }
                if !matches!(&input, Input::File(_)) {
                    polisher.warm(id, &settings, "recording_stopped");
                }
                trace::mark(id, "asr_begin");
                let result = recognize(&mut engine, &resources, input, cancel);
                if cancel.is_cancelled() {
                    continue;
                }
                match result {
                    Ok(mut row) => {
                        trace::mark(id, "asr_result");
                        let result = polisher.process_with_context(
                            &turn,
                            |_| context,
                            &settings,
                            &mut row,
                            |text| {
                                send(Event::Correcting(id, text.to_owned()));
                            },
                        );
                        if let Ok(failure) = result
                            && !cancel.is_cancelled()
                        {
                            if let Some(reason) = failure {
                                crate::connection_check::llm_error(
                                    &bus,
                                    &settings,
                                    voicex_core::llm::model_task(turn.intent),
                                    reason,
                                );
                            }
                            trace::mark(id, "text_ready");
                            send(Event::Recognized(id, Box::new(row), failure));
                        }
                    }
                    Err(e) => {
                        trace::mark(id, "asr_failed");
                        send(Event::Failed(id, e.to_string()));
                    }
                }
            }
        }
    }
}

pub fn worker(
    bus: Bus,
    root: PathBuf,
    resources: PathBuf,
) -> (Sender<Job>, std::thread::JoinHandle<()>) {
    let (tx, rx) = crossbeam_channel::unbounded();
    let handle = std::thread::spawn(move || {
        let send = |event| {
            let _ = bus.try_send(event);
        };
        if crate::updates::ENABLED {
            crate::updates::cleanup(&root);
        }
        let db = open_profile(&root);
        let mut voices = crate::reading::voices::Catalog::default();
        let mut prefs = db
            .as_ref()
            .map_err(|e| e.to_string())
            .and_then(|db| db.get_settings().map_err(|e| e.to_string()))
            .map(|mut settings| {
                settings.localize_default_prompts();
                settings
            })
            .inspect(|settings| {
                send(Event::InputSaved(
                    db.as_ref().map_err(|e| e.to_string()).and_then(|db| {
                        let mut view = inputs::Settings::load(settings, db)?;
                        view.initial_checks = Some(
                            crate::connection_check::Snapshot::load(db).unwrap_or_else(|e| {
                                log::warn!("Unable to load connection checks: {e}");
                                Default::default()
                            }),
                        );
                        Ok(Box::new(view))
                    }),
                ))
            });
        let (pipeline, tasks) = crossbeam_channel::unbounded();
        let processor = prefs.as_ref().ok().map(|settings| {
            let settings = settings.clone();
            let bus = bus.clone();
            std::thread::spawn(move || process(tasks, settings, resources, bus))
        });
        if let Err(error) = &prefs {
            send(Event::StorageError(tr_format!(
                "无法加载设置 · {error}",
                "Could not load settings · {error}"
            )));
        }
        let mut scope = OverviewScope::All;
        let refresh = |scope, committed| match db
            .as_ref()
            .map_err(|e| e.to_string())
            .and_then(|db| snapshot(db, scope).map_err(|e| e.to_string()))
        {
            Ok(history) => send(Event::History(History {
                committed,
                ..history
            })),
            Err(err) => send(Event::StorageError(err)),
        };
        if let Ok(db) = &db {
            if let Err(e) = db.flush_pending_audio_deletes() {
                send(Event::StorageError(e.to_string()));
            }
            match db.hud_visual_style() {
                Ok(Some(style)) => send(Event::LoadedStyle(style)),
                Ok(None) => (),
                Err(e) => send(Event::StorageError(e.to_string())),
            }
        }
        let start_sync = || -> anyhow::Result<_> {
            let notify = bus.clone();
            let started = bus.clone();
            crate::sync::Worker::start(
                open_profile(&root)?,
                &crate::machine::current_machine_fingerprint(),
                move || {
                    let _ = started.try_send(Event::SyncStarted);
                },
                move |automatic, reply| {
                    let result = reply.map(Box::new).map_err(|e| e.to_string());
                    let _ = notify.try_send(Event::SyncDone { automatic, result });
                },
            )
        };
        let mut sync = None;
        if let Ok(db) = &db {
            match store::active_space_in(db.connection()) {
                Ok(Some(space)) if space.scope_config().enabled => match start_sync() {
                    Ok(worker) => sync = Some(worker),
                    Err(e) => send(Event::StorageError(e.to_string())),
                },
                Err(e) => send(Event::StorageError(e.to_string())),
                _ => {}
            }
        }
        refresh(scope, None);
        let mut waiting = std::collections::VecDeque::<(
            Box<HistoryRecord>,
            crate::audio::archive::Pending,
        )>::new();
        let mut deadline = None;
        let mut incoming = rx;
        loop {
            let job = if let Some((mut row, pending)) = waiting.pop_front() {
                let timeout = deadline.map_or_else(crossbeam_channel::never, crossbeam_channel::at);
                match pending.attach_or_yield(&mut row, &incoming, &timeout) {
                    Ok(Some(job)) => {
                        waiting.push_front((row, pending));
                        job
                    }
                    result => {
                        if let Err(e) = result {
                            send(Event::StorageError(tr_format!(
                                "录音未保存 · {e}",
                                "Could not save audio · {e}"
                            )));
                        }
                        Job::Save(row, None)
                    }
                }
            } else if deadline.is_some() {
                break;
            } else {
                incoming.recv().unwrap_or(Job::Quit)
            };
            let changed = |committed| {
                if let Some(worker) = &sync {
                    worker.changed();
                }
                refresh(scope, committed);
            };
            match job {
                Job::Quit => {
                    incoming = crossbeam_channel::never();
                    deadline = Some(std::time::Instant::now() + std::time::Duration::from_secs(1));
                    crate::injector::TextInjector::finish_pending_restore();
                }
                Job::Update(request) => {
                    request.start(bus.clone(), db.as_ref().ok(), root.clone());
                }
                Job::Sync(request) => {
                    let result = (|| -> anyhow::Result<()> {
                        let worker = match &sync {
                            Some(worker) => worker,
                            None => sync.insert(start_sync()?),
                        };
                        worker.send(request)
                    })();
                    if let Err(e) = result {
                        send(Event::SyncDone {
                            automatic: false,
                            result: Err(e.to_string()),
                        });
                    }
                }
                Job::ReloadSync => {
                    // Reload projected prompts/rules without consuming an unrelated UI save receipt.
                    let result = db.as_ref().map_err(|e| e.to_string()).and_then(|db| {
                        let mut current = db.get_settings().map_err(|e| e.to_string())?;
                        current.localize_default_prompts();
                        let view = inputs::Settings::load(&current, db)?;
                        let _ = pipeline.send(Process::Settings(Box::new(current.clone())));
                        prefs = Ok(current);
                        Ok(Box::new(view))
                    });
                    send(Event::SyncSettings(result));
                    refresh(scope, None);
                }
                Job::Scope(next) => {
                    scope = next;
                    refresh(scope, None);
                }
                Job::CopyLatest => {
                    let latest = db.as_ref().map_err(|e| e.to_string()).and_then(|db| {
                        db.get_or_create_device_id()
                            .and_then(|device| {
                                voicex_core::storage::latest_dictation_text_in(
                                    db.connection(),
                                    &device,
                                )
                            })
                            .map_err(|e| e.to_string())
                    });
                    send(Event::LatestDictation(latest));
                }
                Job::Refresh => changed(None),
                Job::AttachTargets => {
                    if let Ok(db) = &db {
                        let dir = db
                            .recordings_dir()
                            .parent()
                            .expect("recordings belong to database");
                        match crate::storage::attach(dir, &bus) {
                            Ok(()) => {
                                let events = bus.clone();
                                crate::audio::output_mute::init(move |status| {
                                    let _ = events.try_send(Event::OutputMute(status.clone()));
                                });
                            }
                            Err(err) => send(Event::StorageError(tr_format!(
                                "无法加载应用列表 · {err}",
                                "Could not load apps · {err}"
                            ))),
                        }
                    }
                    let enabled = crate::post_edit_host::init(&bus)
                        .map(|_| crate::post_edit::diagnostics::enabled())
                        .map_err(|e| e.to_string());
                    send(Event::Library(crate::library::Reply::Tracking(enabled)));
                }
                Job::CaptureTarget => {
                    if let Ok(db) = &db {
                        match crate::storage::capture(db) {
                            Ok(Some(recent)) => send(Event::RecentApps(recent)),
                            Ok(None) => (),
                            Err(e) => log::warn!("Failed to capture recent application: {e}"),
                        }
                    }
                }
                Job::AsrSample(request) => request.start(prefs.as_ref().ok(), Some(&bus)),
                Job::SaveChecks(snapshot) => {
                    if let Ok(db) = &db
                        && let Err(e) = snapshot.store(db)
                    {
                        log::warn!("Unable to save connection checks: {e}");
                    }
                }
                Job::CheckConnection(request) => {
                    if let Ok(s) = &prefs {
                        request.start(s)
                    }
                }
                Job::Provider(request, jobs) => request.start(
                    prefs.as_ref().ok(),
                    db.as_ref().ok().map(|db| (db, jobs)),
                    Some(bus.clone()),
                ),
                Job::CacheModels(update) => {
                    if let Ok(db) = &db
                        && let Err(e) = update.store(db)
                    {
                        log::warn!("Unable to save model cache: {e}");
                    }
                }
                Job::Reveal(key, reply) => {
                    let _ = reply.send(prefs.as_ref().ok().and_then(|s| key.read(s)));
                }
                Job::SetRecording(enabled) => {
                    let result = db.as_ref().map_err(|e| e.to_string()).and_then(|db| {
                        let mut view =
                            inputs::Settings::try_from(prefs.as_ref().map_err(Clone::clone)?)?;
                        view.recordings = crate::audio::archive::set_enabled(db, enabled)
                            .map_err(|e| e.to_string())?;
                        Ok(Box::new(view))
                    });
                    send(Event::InputSaved(result));
                }
                Job::SetInput(change, base) => {
                    let knowledge_edit = matches!(
                        change,
                        inputs::Edit::Dictionary(_)
                            | inputs::Edit::Rules(_)
                            | inputs::Edit::Speech(_)
                            | inputs::Edit::Polish(_)
                    );
                    let retention = matches!(
                        change,
                        inputs::Edit::TextDays(_) | inputs::Edit::AudioDays(_)
                    );
                    let result = db.as_ref().map_err(|e| e.to_string()).and_then(|db| {
                        let saved = change.persist(db, base)?;
                        let inputs = inputs::Settings::load(&saved, db)?;
                        let _ = pipeline.send(Process::Settings(Box::new(saved.clone())));
                        prefs = Ok(saved);
                        Ok(inputs)
                    });
                    let cleanup = retention && result.is_ok();
                    if result.is_ok()
                        && let Some(worker) = &sync
                        && knowledge_edit
                    {
                        worker.changed();
                    }
                    send(Event::InputSaved(result.map(Box::new)));
                    if cleanup {
                        refresh(scope, None);
                    }
                }
                Job::Deliver(id, row, cancel) => {
                    if let Err(crossbeam_channel::SendError(Process::Deliver(_, row, _))) =
                        pipeline.send(Process::Deliver(id, row, cancel))
                    {
                        send(Event::Delivered(
                            id,
                            row,
                            crate::injector::InjectionOutcome::Failed,
                        ));
                    }
                }
                Job::Batch(request) => {
                    request.start(bus.clone(), prefs.as_ref().ok(), db.as_ref().ok())
                }
                Job::Stream(connection) => {
                    connection.start(bus.clone(), prefs.as_ref().ok(), db.as_ref().ok())
                }
                Job::Warm(id, prewarm) => {
                    if let Ok(settings) = &prefs {
                        let _ = pipeline.send(Process::Warm(id));
                        if let Some(tx) = prewarm
                            && !tx.is_closed()
                        {
                            let _ = tx.send(
                                crate::asr::transcribe_local_client::prewarm_for_recording(
                                    settings.transcribe_local_model.clone(),
                                ),
                            );
                        }
                    }
                }
                Job::Recognize(turn, input) => {
                    if turn.cancel.is_cancelled() {
                        continue;
                    }
                    let id = turn.id;
                    let (Ok(db), Ok(settings)) = (&db, &prefs) else {
                        send(Event::Failed(id, tr("无法读取听写设置").into()));
                        continue;
                    };
                    let context = if turn.intent == crate::ProcessingIntent::Assistant
                        && settings.enable_llm_correction
                        && settings.enable_llm_history_context
                    {
                        voicex_core::llm::recent(db, voicex_core::llm::LLM_HISTORY_LIMIT)
                    } else {
                        vec![]
                    };
                    if pipeline
                        .send(Process::Recognize(turn, input, context))
                        .is_err()
                    {
                        send(Event::Failed(id, tr("无法读取听写设置").into()));
                    }
                }
                Job::Read(request) => request.start(
                    bus.clone(),
                    prefs.as_ref().ok().cloned(),
                    voices.snapshot(prefs.as_ref().ok(), db.as_ref().ok()),
                ),
                Job::Voices(request, jobs) => {
                    voices.start(request, &bus, prefs.as_ref().ok(), db.as_ref().ok(), jobs);
                }
                Job::VoiceResult(result) => voices.finish(result, &bus, db.as_ref().ok()),
                #[cfg(target_os = "macos")]
                Job::SystemVoices(items) => voices.replace_system_voices(items),
                Job::ReadUsage(delta) => {
                    if let Ok(db) = &db {
                        match db
                            .get_or_create_device_id()
                            .and_then(|id| db.record_tts_usage(&id, &delta))
                        {
                            Ok(()) => changed(None),
                            Err(e) => send(Event::StorageError(tr_format!(
                                "朗读统计未保存 · {e}",
                                "Could not save reading statistics · {e}"
                            ))),
                        }
                    }
                }
                Job::Save(row, Some(pending)) => waiting.push_back((row, pending)),
                Job::Save(row, None) => {
                    if row.error_code != 0 && row.audio_path.is_none() && row.text.trim().is_empty()
                    {
                        continue;
                    }
                    let committed = row.id.clone();
                    let audio = row.audio_path.clone();
                    match db
                        .as_ref()
                        .map_err(|e| e.to_string())
                        .and_then(|db| db.persist_record(*row).map_err(|e| e.to_string()))
                    {
                        Ok(true) => changed(Some(committed)),
                        other => {
                            if let (Some(path), Ok(db)) = (audio, &db)
                                && let Err(error) = db.discard_unreferenced_recording(&path)
                            {
                                log::warn!("Could not clean up uncommitted recording: {error}");
                            }
                            if let Err(e) = other {
                                send(Event::StorageError(tr_format!(
                                    "记录未保存，请先复制结果 · {e}",
                                    "Could not save record. Copy the result first. {e}"
                                )));
                            } else {
                                changed(Some(committed));
                            }
                        }
                    }
                }
                Job::HistoryTask(task) => task.start(db.as_ref().ok(), bus.clone()),
                Job::Library(request) => {
                    let resolving =
                        matches!(request, crate::library::Request::Detail(_, _, Some(_)));
                    let result = request.run(db.as_ref().map_err(|e| e.to_string()));
                    let edited =
                        resolving || matches!(result, crate::library::Reply::Edited(_, Ok(())));
                    send(Event::Library(result));
                    if edited {
                        changed(None);
                    }
                }
                Job::Delete(id) => {
                    if let Ok(db) = &db {
                        match db.delete_history_record(&id) {
                            Ok(()) => changed(None),
                            Err(e) => send(Event::StorageError(e.to_string())),
                        }
                    }
                }
                Job::Style(style) => {
                    if let Ok(db) = &db
                        && let Err(e) = db.set_hud_visual_style(style)
                    {
                        send(Event::StorageError(e.to_string()));
                    }
                }
            }
        }
        drop(sync);
        drop(pipeline);
        if let Some(processor) = processor
            && processor.join().is_err()
        {
            trace::mark(0, "processor_failed");
        }
        crate::injector::TextInjector::finish_pending_restore();
        if let Ok(db) = db
            && db.close().is_err()
        {
            trace::mark(0, "lab_close_failed");
        }
        #[cfg(test)]
        send(Event::DictationReleased);
    });
    (tx, handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overview_compares_both_features_with_the_same_local_only_totals() {
        let root = tempfile::tempdir().unwrap();
        let db = Database::open(root.path()).unwrap();
        let id = db.get_or_create_device_id().unwrap();
        db.connection()
            .execute(
                "INSERT INTO device_usage_stats(device_id,total_characters,tts_read_count)
             VALUES (?1,100,2),('other',30,5)",
                [&id],
            )
            .unwrap();
        let all = snapshot(&db, OverviewScope::All).unwrap();
        let local = snapshot(&db, OverviewScope::Local).unwrap();
        let counts = |s: &UsageStats| (s.total_characters, s.tts.read_count);
        assert_eq!(counts(&all.totals), (130, 7));
        assert_eq!(counts(&local.totals), (100, 2));
        assert_eq!(
            counts(&all.local_comparison.unwrap()),
            counts(&local.totals)
        );
        assert!(local.local_comparison.is_none());
    }

    #[cfg(feature = "stream-integration")]
    #[test]
    fn saved_text_rules_affect_the_next_utterance_and_failed_edits_leave_them_intact() {
        use crate::inputs::Edit;
        use voicex_core::settings::ReplacementRule;
        let root = tempfile::tempdir().unwrap();
        let (bus, events) = async_channel::unbounded();
        let (jobs, _worker) = worker(bus, root.path().into(), PathBuf::new());
        let next = || events.recv_blocking().unwrap();
        let Event::InputSaved(Ok(initial)) = next() else {
            panic!()
        };
        assert!(matches!(next(), Event::History(_)));
        let mut settings = initial.text_rules;
        settings.trailing = true;
        settings.threshold = "3".into();
        settings.blank_lines = true;
        settings.rules = vec![
            ReplacementRule {
                id: "first".into(),
                keyword: "语音".into(),
                replacement: "vx1".into(),
                match_mode: "exact".into(),
                enabled: true,
            },
            ReplacementRule {
                id: "second".into(),
                keyword: "VX".into(),
                replacement: "VoiceX".into(),
                match_mode: "contains".into(),
                enabled: true,
            },
            ReplacementRule {
                id: "third".into(),
                keyword: "([0-9])".into(),
                replacement: "\n\n第 $1 行".into(),
                match_mode: "regex".into(),
                enabled: true,
            },
        ];
        let submit = |settings| {
            jobs.send(Job::SetInput(Edit::Rules(settings), None))
                .unwrap()
        };
        let recognize = |id| {
            jobs.send(Job::Recognize(
                Turn {
                    id,
                    cancel: Cancel::default(),
                    intent: crate::ProcessingIntent::Assistant,
                },
                Input::Cloud {
                    text: "语音。".into(),
                    model: "fixture".into(),
                    duration_ms: 250,
                },
            ))
            .unwrap();
            let Event::Recognized(_, row, None) = next() else {
                panic!("missing result")
            };
            assert_eq!(row.original_text.as_deref(), Some("语音。"));
            row.text
        };
        submit(settings.clone());
        assert!(matches!(next(), Event::InputSaved(Ok(_))));
        assert_eq!(recognize(1), "VoiceX\n第 1 行");
        let mut invalid = settings.clone();
        invalid.rules[2].keyword = "[".into();
        submit(invalid);
        assert!(matches!(next(), Event::InputSaved(Err(_))));
        assert_eq!(recognize(2), "VoiceX\n第 1 行");
        settings.rules[1].enabled = false;
        settings.rules.pop();
        submit(settings.clone());
        assert!(matches!(next(), Event::InputSaved(Ok(_))));
        assert_eq!(recognize(3), "vx1");
        settings.rules.clear();
        submit(settings);
        assert!(matches!(next(), Event::InputSaved(Ok(_))));
        assert_eq!(recognize(4), "语音");
        jobs.send(Job::Quit).unwrap();
        assert!(matches!(next(), Event::DictationReleased));
    }

    #[cfg(feature = "stream-integration")]
    #[test]
    fn dictionary_and_rule_edits_survive_reopen_and_queue_local_knowledge_changes() {
        use crate::inputs::Edit;
        use voicex_core::{
            settings::ReplacementRule,
            sync_v2::{knowledge, store},
        };
        use voicex_sync_protocol::SyncDomain;
        let root = tempfile::tempdir().unwrap();
        let db = open_profile(root.path()).unwrap();
        let c = db.connection();
        let identity = voicex_core::sync_v2::device::reconcile_startup_device_identity_in(
            c,
            &root.path().join("dictation"),
            &crate::machine::current_machine_fingerprint(),
        )
        .unwrap();
        store::upsert_sync_space_tx(
            c,
            "lab",
            "selfhost",
            "https://sync.invalid",
            "test",
            "test",
            &identity.device_id,
            true,
            true,
            Some("fixture"),
            true,
        )
        .unwrap();
        for d in [SyncDomain::Dictionary, SyncDomain::Rules] {
            knowledge::set_enabled(c, "lab", d, true).unwrap();
        }
        db.close().unwrap();
        let (bus, events) = async_channel::unbounded();
        let (jobs, _worker) = worker(bus, root.path().into(), PathBuf::new());
        let next = || events.recv_blocking().unwrap();
        let Event::InputSaved(Ok(initial)) = next() else {
            panic!()
        };
        // This fixture deliberately has a non-loopback URL. Local edits must
        // remain usable and queued while the background connection is rejected.
        let mut history = false;
        let mut rejected = false;
        for _ in 0..2 {
            match next() {
                Event::History(_) => history = true,
                Event::SyncDone {
                    automatic: true,
                    result: Err(e),
                } if e == crate::sync::LOOPBACK_ONLY => rejected = true,
                _ => panic!("unexpected startup event"),
            }
        }
        assert!(history && rejected);
        let mut rules = initial.text_rules;
        rules.rules.push(ReplacementRule {
            id: "stable".into(),
            keyword: "未识别".into(),
            replacement: "VoiceX".into(),
            enabled: true,
            match_mode: "contains".into(),
        });
        for edit in [
            Edit::Dictionary(vec!["语音".into(), "VoiceX".into()]),
            Edit::Rules(rules.clone()),
            Edit::Dictionary(vec!["VoiceX".into()]),
        ] {
            jobs.send(Job::SetInput(edit, None)).unwrap();
        }
        for _ in 0..3 {
            assert!(matches!(next(), Event::InputSaved(Ok(_))));
        }
        jobs.send(Job::Quit).unwrap();
        assert!(matches!(next(), Event::DictationReleased));
        let db = open_profile(root.path()).unwrap();
        let saved = db.get_settings().unwrap();
        assert_eq!(saved.dictionary_text, "VoiceX");
        assert_eq!(saved.replacement_rules, rules.rules);
        assert_eq!(crate::asr::AsrConfig::from(&saved).hotwords, ["VoiceX"]);
        let count: i64 = db
            .connection()
            .query_row(
                "SELECT count(*) FROM sync_outbox_ops WHERE op_type='knowledge.change'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 4);
        db.close().unwrap();
    }

    #[cfg(feature = "stream-integration")]
    #[test]
    fn streaming_result_uses_the_same_cancel_and_single_commit_path() {
        let root = tempfile::tempdir().unwrap();
        let (bus, events) = async_channel::unbounded();
        let (jobs, _worker) = worker(bus, root.path().into(), PathBuf::new());
        let next = || events.recv_blocking().unwrap();
        assert!(matches!(next(), Event::InputSaved(Ok(_))));
        assert!(matches!(next(), Event::History(h) if h.rows.is_empty()));
        let recognize = |id, cancel| {
            Job::Recognize(
                Turn {
                    id,
                    cancel,
                    intent: crate::ProcessingIntent::Assistant,
                },
                Input::Cloud {
                    model: crate::asr::MODEL.into(),
                    text: "今天天气晴朗。".into(),
                    duration_ms: 1234,
                },
            )
        };
        let cancel = Cancel::default();
        cancel.cancel();
        jobs.send(recognize(1, cancel)).unwrap();
        jobs.send(recognize(2, Cancel::default())).unwrap();
        let Event::Recognized(2, row, None) = next() else {
            panic!("expected final candidate")
        };
        assert_eq!(row.asr_model_name.as_deref(), Some(crate::asr::MODEL));
        assert_eq!(row.duration_ms, 1234);
        assert!(row.audio_path.is_none());
        jobs.send(Job::Save(row, None)).unwrap();
        jobs.send(Job::Quit).unwrap();
        assert!(
            matches!(next(), Event::History(h) if h.rows.len() == 1 && h.totals.total_recording_count == 1)
        );
        assert!(matches!(next(), Event::DictationReleased));
    }

    #[test]
    fn pending_recording_yields_to_settings_then_attaches_to_the_failed_turn() {
        let root = tempfile::tempdir().unwrap();
        let (request, pending) = crate::audio::archive::pair(root.path().canonicalize().unwrap());
        let mut row = HistoryRecord::failed_asr("".into(), "assistant_raw", None, "offline".into());
        let (jobs, incoming) = crossbeam_channel::bounded(1);
        let deadline = crossbeam_channel::never();
        jobs.send(Job::SetRecording(true)).unwrap();
        assert!(matches!(
            pending
                .attach_or_yield(&mut row, &incoming, &deadline)
                .unwrap(),
            Some(Job::SetRecording(true))
        ));
        assert!(row.audio_path.is_none());

        let mut writer = request.start(16000);
        writer.append(&[7; 1600]);
        writer.finish();
        jobs.send(Job::Quit).unwrap();
        assert!(
            pending
                .attach_or_yield(&mut row, &incoming, &deadline)
                .unwrap()
                .is_none()
        );
        assert_eq!(row.duration_ms, 100);
        assert!(std::path::Path::new(&row.audio_path.unwrap()).is_file());
        assert!(matches!(incoming.try_recv(), Ok(Job::Quit)));
    }

    #[test]
    fn audio_policy_survives_restart_and_prunes_without_changing_usage() {
        use crate::{audio::archive, inputs::Edit};
        let root = tempfile::tempdir().unwrap();
        let (bus, events) = async_channel::unbounded();
        let (jobs, _worker) = worker(bus, root.path().into(), PathBuf::new());
        let send = |job| jobs.send(job).unwrap();
        let next = || events.recv_blocking().unwrap();
        assert!(matches!(next(), Event::InputSaved(Ok(p)) if p.recordings.is_none()));
        assert!(matches!(next(), Event::History(_)));
        send(Job::SetRecording(true));
        let Event::InputSaved(Ok(p)) = next() else {
            panic!()
        };
        let dir = p.recordings.unwrap();
        assert_eq!(
            dir,
            root.path()
                .canonicalize()
                .unwrap()
                .join("dictation/recordings")
        );
        send(Job::SetInput(Edit::AudioDays(0), None));
        assert!(
            matches!(next(), Event::InputSaved(Ok(p)) if p.audio_days == 0 && p.recordings.is_some())
        );
        assert!(matches!(next(), Event::History(_)));
        let capture = |dir| {
            let (request, pending) = archive::pair(dir);
            let mut writer = request.start(44100);
            writer.append(&[5; 4410]);
            writer.finish();
            pending
        };
        let mut row = voicex_core::local_asr::dictation_record("test".into(), 100, "local".into());
        row.timestamp = (chrono::Utc::now() - chrono::Duration::days(9)).to_rfc3339();
        send(Job::Save(Box::new(row), Some(capture(dir.clone()))));
        let Event::History(h) = next() else { panic!() };
        let path = PathBuf::from(h.rows[0].audio_path.as_ref().unwrap());
        assert_eq!(path.parent(), Some(dir.as_path()));
        assert!(path.is_file());
        send(Job::SetRecording(false));
        assert!(matches!(next(), Event::InputSaved(Ok(p)) if p.recordings.is_none()));
        assert!(path.exists());
        send(Job::SetInput(Edit::AudioDays(7), None));
        assert!(matches!(next(), Event::InputSaved(Ok(_))));
        assert!(
            matches!(next(), Event::History(h) if h.rows[0].audio_path.is_none() && h.rows[0].text == "test")
        );
        assert!(!path.exists());
        send(Job::SetInput(Edit::TextDays(7), None));
        assert!(matches!(next(), Event::InputSaved(Ok(_))));
        assert!(
            matches!(next(), Event::History(h) if h.rows.is_empty() && h.totals.total_recording_count == 1)
        );
        send(Job::SetRecording(true));
        assert!(matches!(next(), Event::InputSaved(Ok(_))));
        send(Job::Quit);
        assert!(matches!(next(), Event::DictationReleased));
        let db = open_profile(root.path()).unwrap();
        assert_eq!(archive::selected(&db).unwrap(), Some(dir));
        let saved = db.get_settings().unwrap();
        assert_eq!(
            (saved.text_retention_days, saved.audio_retention_days),
            (7, 7)
        );
    }

    #[test]
    fn audio_write_failure_still_commits_recognition() {
        let root = tempfile::tempdir().unwrap();
        let (bus, events) = async_channel::unbounded();
        let (jobs, _worker) = worker(bus, root.path().into(), PathBuf::new());
        let next = || events.recv_blocking().unwrap();
        assert!(matches!(next(), Event::InputSaved(Ok(_))));
        assert!(matches!(next(), Event::History(_)));
        let blocked = root.path().join("blocked");
        std::fs::write(&blocked, b"untouched").unwrap();
        let (mut request, pending) = crate::audio::archive::pair(blocked.clone());
        request.share_for_batch = true;
        let mut writer = request.start(16000);
        writer.append(&[1; 480]);
        assert!(writer.finish().is_none());
        let row = voicex_core::local_asr::dictation_record("test".into(), 30, "local".into());
        jobs.send(Job::Save(Box::new(row), Some(pending))).unwrap();
        jobs.send(Job::Quit).unwrap();
        assert!(matches!(next(), Event::StorageError(_)));
        assert!(
            matches!(next(), Event::History(h) if h.rows[0].audio_path.is_none() && h.rows[0].text == "test")
        );
        assert!(matches!(next(), Event::DictationReleased));
        assert_eq!(std::fs::read(blocked).unwrap(), b"untouched");
    }

    #[test]
    fn reveal_and_delete_use_the_committed_node_in_an_isolated_lab() {
        use crate::inputs::{Edit, SecretKey};
        let root = tempfile::tempdir().unwrap();
        let db = open_profile(root.path()).unwrap();
        let mut initial = db.get_settings().unwrap();
        initial.llm_provider_type = "custom".into();
        initial.llm_active_custom_endpoint_id = "fixture".into();
        initial
            .llm_custom_endpoints
            .push(voicex_core::settings::CustomLlmEndpoint {
                id: "fixture".into(),
                name: "Fixture".into(),
                model: "sample".into(),
                api_key: "test-only".into(),
                base_url: "https://example.invalid".into(),
                api_mode: "chat_completions".into(),
                reasoning_effort: String::new(),
                extra_body: String::new(),
            });
        db.save_settings(&initial).unwrap();
        db.close().unwrap();
        let (bus, events) = async_channel::unbounded();
        let (jobs, _worker) = worker(bus, root.path().into(), PathBuf::new());
        let next = || events.recv_blocking().unwrap();
        assert!(matches!(next(), Event::InputSaved(Ok(_))));
        assert!(matches!(next(), Event::History(_)));
        let reveal = || {
            let (reply, rx) = tokio::sync::oneshot::channel();
            jobs.send(Job::Reveal(
                SecretKey::Connection("fixture".into(), false),
                reply,
            ))
            .unwrap();
            rx.blocking_recv().unwrap()
        };
        assert_eq!(reveal().as_deref(), Some("test-only"));
        jobs.send(Job::SetInput(
            Edit::RemoveAccount("fixture".into(), true),
            None,
        ))
        .unwrap();
        assert!(matches!(next(), Event::InputSaved(Ok(_))));
        assert!(reveal().is_none());
        jobs.send(Job::Quit).unwrap();
        assert!(matches!(next(), Event::DictationReleased));
        let db = open_profile(root.path()).unwrap();
        let saved = db.get_settings().unwrap();
        assert!(
            saved.llm_custom_endpoints.is_empty()
                && saved.llm_active_custom_endpoint_id == "fixture"
        );
        assert!(voicex_core::llm::validate_llm_provider_key(&saved, "follow").is_err());
        db.close().unwrap();
    }

    #[test]
    #[ignore = "opens a temporary Lab database and starts the settings worker"]
    fn input_edits_survive_reopen_without_resetting_other_fields() {
        use crate::inputs::Edit;
        let root = tempfile::tempdir().unwrap();
        let db = open_profile(root.path()).unwrap();
        let mut initial = db.get_settings().unwrap();
        initial.max_recording_minutes = 4;
        initial.llm_openai_api_key = "lab-synthetic-value".into();
        initial.dictionary_text = "synthetic entry".into();
        db.save_settings(&initial).unwrap();
        db.close().unwrap();

        let (bus, events) = async_channel::unbounded();
        let (jobs, _worker) = worker(bus, root.path().into(), PathBuf::new());
        let next = || events.recv_blocking().unwrap();
        assert!(matches!(next(), Event::InputSaved(Ok(_))));
        assert!(matches!(next(), Event::History(_)));
        let chord = crate::hotkey::Binding::from_storage("311|4608|0").unwrap();
        use crate::{
            inputs::Shortcut,
            reading::Engine,
            tts::{Detail, reading::ReadKind},
        };
        let read = crate::hotkey::Binding::new('K' as u32, 0x1000, false);
        let summary = crate::hotkey::Binding::new('S' as u32, 0x1000, false);
        let mut endpoint = crate::polish::Preferences::from(&initial)
            .profiles
            .into_iter()
            .find(|p| p.endpoint.provider == "custom")
            .unwrap()
            .endpoint;
        endpoint.name = "隔离测试".into();
        endpoint.config.base_url = "https://example.invalid/v1".into();
        endpoint.config.api_key = "test-llm-only".into();
        endpoint.config.model_name = "manual-long-model-name".repeat(6);
        endpoint.config.api_mode = voicex_core::llm::LLMApiMode::Responses;
        for edit in [
            Edit::DefaultModel(Box::new(endpoint)),
            Edit::TaskModel(voicex_core::settings::services::Task::ReadTranslate, None),
            Edit::ReadingEnabled(ReadKind::Summary, true),
            Edit::Hotkey(
                Shortcut::Reading(ReadKind::Summary).assign(),
                Some(summary.clone()),
            ),
            Edit::Hotkey(
                Shortcut::Reading(ReadKind::Read).assign(),
                Some(read.clone()),
            ),
            Edit::Provider(Engine::Edge),
            Edit::Voice(Engine::Edge, "synthetic-voice".into()),
            Edit::TranslateVoice("translated-voice".into()),
            Edit::SourceLanguage("zh-TW".into()),
            Edit::Target("ja".into()),
            Edit::Preprocess(true),
            Edit::Detail(Detail::Detailed),
            Edit::TranslateHistory(false),
            Edit::TranslateCopy(true),
            Edit::Rate(Engine::Edge.id().into(), 150),
            Edit::ReadClipboard(false),
            Edit::Captions(false),
            Edit::Hotkey(Shortcut::Dictation.assign(), Some(chord.clone())),
            Edit::Asr(crate::asr::Change::Qwen(crate::asr::Qwen {
                region: crate::asr::Region::Singapore,
                language: "zh".into(),
                key: "test-asr-only".into(),
                mode: crate::asr::Mode::Batch,
                batch_model: "qwen3-asr-flash".into(),
                ..Default::default()
            })),
            Edit::Asr(crate::asr::Change::Volcengine(
                crate::asr::volcengine::Draft {
                    app: "volc-app".into(),
                    extended_hotwords: false,
                    access: "volc-access".into(),
                    resource: "resource".into(),
                    url: crate::asr::volcengine::ASYNC.into(),
                    two_pass: true,
                    ddc: false,
                    end: String::new(),
                    force: "5200".into(),
                    dictionary: false,
                },
            )),
            Edit::Asr(crate::asr::Change::Local),
            Edit::Asr(crate::asr::Change::Qwen(crate::asr::Qwen {
                region: crate::asr::Region::Singapore,
                language: "zh".into(),
                key: String::new(),
                mode: crate::asr::Mode::Refine,
                batch_model: "qwen-audio-3.1-asr-flash".into(),
                workspace: "lab-space".into(),
                options: crate::asr::Options {
                    model: "qwen-audio-3.1-asr-flash-message".into(),
                    native_polish: true,
                    ..Default::default()
                },
            })),
            Edit::Device("Test mic".into()),
            Edit::ReadySound(false),
            Edit::MuteOutput(true),
            Edit::HudTransparent(true),
            Edit::RecordingMinutes(30),
            Edit::Injection(crate::injector::TextInjectionMode::Typing),
            Edit::Hold(700),
            Edit::Window(320),
            Edit::DoubleTap(false),
            Edit::Theme(crate::theme::Appearance::Dark),
        ] {
            jobs.send(Job::SetInput(edit, None)).unwrap();
            assert!(matches!(next(), Event::InputSaved(Ok(_))));
        }
        jobs.send(Job::SetInput(
            Edit::Hotkey(
                Shortcut::Reading(ReadKind::Read).assign(),
                Some(chord.clone()),
            ),
            None,
        ))
        .unwrap();
        assert!(matches!(next(), Event::InputSaved(Err(_))));
        jobs.send(Job::ReadUsage(voicex_core::storage::TtsCounters {
            read_count: 1,
            characters: 12,
            duration_ms: 650,
            ..Default::default()
        }))
        .unwrap();
        assert!(matches!(next(), Event::History(_)));
        jobs.send(Job::Quit).unwrap();
        assert!(matches!(next(), Event::DictationReleased));
        let db = open_profile(root.path()).unwrap();
        let saved = db.get_settings().unwrap();
        let input = inputs::Settings::try_from(&saved).unwrap();
        assert!(
            input.asr.route == crate::asr::Route::Qwen(crate::asr::Mode::Refine)
                && input.asr.has_key
        );
        assert_eq!(input.asr.region, crate::asr::Region::Singapore);
        assert_eq!(input.asr.mode, crate::asr::Mode::Refine);
        assert_eq!(input.asr.batch_model, "qwen-audio-3.1-asr-flash");
        assert_eq!(input.asr.workspace, "lab-space");
        assert!(input.asr.options.native_polish && crate::asr::message(&input.asr.options.model));
        assert_eq!(input.asr.language, "zh");
        assert_eq!(saved.qwen_asr_api_key, "test-asr-only");
        assert_eq!(saved.asr_app_key, "volc-app");
        assert_eq!(saved.asr_access_key, "volc-access");
        assert!(saved.enable_nonstream && !saved.enable_ddc);
        assert_eq!(
            (saved.end_window_size, saved.force_to_speech_time),
            (None, Some(5200))
        );
        assert_eq!(saved.asr_dictionary_enabled.get("volcengine"), Some(&false));
        let config = voicex_core::llm::build_llm_config_from_settings(&saved);
        assert_eq!(config.api_key, "test-llm-only");
        assert_eq!(config.model_name, "manual-long-model-name".repeat(6));
        assert_eq!(config.api_mode, voicex_core::llm::LLMApiMode::Responses);
        assert_eq!(
            input.polish.profiles[input.polish.selected].endpoint.name,
            "隔离测试"
        );
        assert_eq!(input.binding, Some(chord));
        assert_eq!(input.read.binding, Some(read));
        assert_eq!(input.read.key(ReadKind::Summary), Some(&summary));
        assert_eq!(input.read.keys(input.binding.as_ref()).len(), 3);
        assert!(input.services.tasks.is_empty());
        assert_eq!(input.read.detail, Detail::Detailed);
        assert_eq!(input.read.source, "zh-TW");
        assert_eq!(input.read.target, "ja");
        assert_eq!(
            input.read.voice_override.as_deref(),
            Some("translated-voice")
        );
        assert!(
            input.read.preprocess && input.read.copy_translation && !input.read.save_translation
        );
        assert_eq!(
            input.read.plan.request.voice.as_deref(),
            Some("synthetic-voice")
        );
        assert_eq!(input.read.plan.request.rate, Some(0.75));
        assert!(!input.read.plan.captions);
        assert!(!input.read.plan.clipboard);
        assert!(!input.ready_sound && input.mute_output && input.hud_transparent);
        assert_eq!(input.injection, crate::injector::TextInjectionMode::Typing);
        assert_eq!(input.appearance, crate::theme::Appearance::Dark);
        assert_eq!(saved.llm_openai_api_key, initial.llm_openai_api_key);
        let totals = snapshot(&db, OverviewScope::Local).unwrap().totals;
        assert_eq!(totals.total_recording_count, 0);
        assert_eq!(
            (
                totals.tts.read_count,
                totals.tts.characters,
                totals.tts.duration_ms
            ),
            (1, 12, 650)
        );
        assert_eq!(input.device.as_deref(), Some("Test mic"));
        assert_eq!(input.timing.hold_ms, 700);
        // Qwen final pass caps this session without rewriting the user preference.
        assert_eq!(input.timing.seconds, 300);
        assert_eq!(input.timing.window_ms, 320);
        assert_eq!(
            input.timing.trigger,
            crate::gesture::TranslationTriggerMode::Off
        );
        assert_eq!(saved.translation_enabled, initial.translation_enabled);
        assert_eq!(saved.max_recording_minutes, 30);
        assert_eq!(saved.dictionary_text, initial.dictionary_text);
        assert!(snapshot(&db, OverviewScope::Local).unwrap().rows.is_empty());
    }

    // Drive the same worker and event queue as the window, including on
    // non-interactive Windows runners. Only an accepted result may be saved.
    #[cfg(feature = "local-asr-integration")]
    #[test]
    fn offline_worker_cancel_retry_commit_and_exit() {
        let root = tempfile::tempdir().unwrap();
        let engine = PathBuf::from(std::env::var_os("LAB_ENGINE").expect("set LAB_ENGINE"));
        let speech = PathBuf::from(std::env::var_os("LAB_SPEECH").expect("set LAB_SPEECH"));
        let (bus, events) = async_channel::unbounded();
        let (models, updates) = async_channel::unbounded();
        crate::asr::local::init(root.path(), engine.clone(), models).unwrap();
        let (jobs, _worker) = worker(bus, root.path().into(), engine);
        let send = |job| jobs.send(job).unwrap();
        let next = || events.recv_blocking().unwrap();
        assert!(matches!(next(), Event::InputSaved(Ok(_))));
        assert!(matches!(next(), Event::History(h) if h.rows.is_empty()));
        let (reply, rx) = tokio::sync::oneshot::channel();
        send(Job::AsrSample(crate::asr::Sample {
            change: crate::asr::Change::Local,
            reply,
        }));
        let sample = rx.blocking_recv().unwrap();
        crate::asr::transcribe_local_client::shutdown_before_exit();
        assert!(!sample.unwrap().is_empty());
        while let Ok(update) = updates.try_recv() {
            assert!(matches!(update, Event::Models(_)));
        }
        assert!(events.is_empty());
        let cancelled = Cancel::default();
        cancelled.cancel();
        let turn = |id, cancel| Turn {
            id,
            intent: crate::ProcessingIntent::Assistant,
            cancel,
        };
        send(Job::Recognize(
            turn(1, cancelled),
            Input::File(speech.clone()),
        ));
        let mut silence = Audio::new(16000).unwrap();
        silence.append(&[0; 32000]).unwrap();
        send(Job::Recognize(
            turn(2, Cancel::default()),
            Input::Mic(silence),
        ));
        send(Job::Recognize(
            turn(3, Cancel::default()),
            Input::File(speech),
        ));
        assert!(matches!(next(), Event::Failed(2, _)));
        let Event::Recognized(3, row, None) = next() else {
            panic!("expected a transcript after retry");
        };
        let id = row.id.clone();
        send(Job::Save(row, None));
        send(Job::Quit);
        assert!(matches!(next(), Event::History(h) if h.rows.len() == 1 && h.rows[0].id == id));
        assert!(matches!(next(), Event::DictationReleased));
        verify_fixture(root.path(), false).unwrap();
    }

    #[test]
    #[ignore = "creates an isolated Lab store; run explicitly"]
    fn isolated_history_and_styles_never_open_the_parent_store() {
        let root = tempfile::tempdir().unwrap();
        let sentinel = root.path().join("voicex.db");
        std::fs::write(&sentinel, b"untouched").unwrap();
        let db = open_profile(root.path()).unwrap();
        assert!(snapshot(&db, OverviewScope::Local).unwrap().rows.is_empty());
        db.set_hud_visual_style("classic").unwrap();
        db.close().unwrap();
        let db = open_profile(root.path()).unwrap();
        assert_eq!(db.hud_visual_style().unwrap().as_deref(), Some("classic"));
        db.close().unwrap();
        assert_eq!(std::fs::read(sentinel).unwrap(), b"untouched");
    }

    #[test]
    #[ignore = "uses temporary hardlinks and, on Unix, symlinks"]
    fn linked_db_is_rejected_before_opening() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("dictation");
        std::fs::create_dir(&path).unwrap();
        let db = path.join("voicex.db");
        let sentinel = root.path().join("outside");
        std::fs::write(&sentinel, b"fixture").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&sentinel, &db).unwrap();
            assert!(open_profile(root.path()).is_err());
            std::fs::remove_file(&db).unwrap();
        }
        std::fs::hard_link(&sentinel, &db).unwrap();
        assert!(open_profile(root.path()).is_err());
        assert_eq!(std::fs::read(sentinel).unwrap(), b"fixture");
    }
}
