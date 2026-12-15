//! Requests for the Lab database worker. Full-text scans run separately on
//! the same read-only, cancellable connections used by the original shell.
use crate::i18n::tr;
use crate::tts::CancelToken;
use chrono::Local;
use std::path::{Path, PathBuf};
use voicex_core::{
    storage::{
        AppUsageRange, AppUsageStat, DailyActivityResponse, Database, HistoryRecord,
        HistoryRecordType, edits, history_search::SearchReaders,
    },
    sync_v2::{
        edit_resolution::resolve_edit_conflict_with_parents_in,
        store::{self, EditConflictAlternative, ModelUsageResponse, OverviewScope},
    },
};

pub struct Detail {
    pub record: HistoryRecord,
    pub alternatives: Vec<EditConflictAlternative>,
}

pub struct Resolution {
    text: Option<String>,
    parents: Vec<String>,
}

impl Detail {
    fn load(db: &Database, id: &str) -> anyhow::Result<Box<Self>> {
        let record = db.history_record(id)?;
        let alternatives = if record.has_edit_conflict {
            store::list_edit_conflict_alternatives_in(db.connection(), id)?
        } else {
            Vec::new()
        };
        Ok(Box::new(Self {
            record,
            alternatives,
        }))
    }

    /// Use the heads on display, never a fresh set fetched when saving.
    pub fn choose(&self, alternative: Option<usize>) -> Resolution {
        let text = match alternative {
            None => self.record.edited_text.clone(),
            Some(i) => self.alternatives[i].final_text.clone(),
        };
        let parents = self
            .record
            .active_edit_id
            .iter()
            .cloned()
            .chain(self.alternatives.iter().map(|a| a.edit_id.clone()))
            .collect();
        Resolution { text, parents }
    }
}

pub struct Insights {
    pub activity: DailyActivityResponse,
    pub apps: Vec<AppUsageStat>,
    pub models: ModelUsageResponse,
}

pub enum Request {
    Tracking(bool),
    Comparisons(u64, usize, usize),
    DiscardEdit(String, String),
    Open,
    OpenFolder,
    Recording(String, CancelToken),
    Detail(u64, String, Option<Resolution>),
    Stats(AppUsageRange, OverviewScope),
    Edit {
        id: String,
        text: String,
        parents: Vec<String>,
    },
}

pub enum Reply {
    Folder(Result<PathBuf, String>),
    Tracking(Result<bool, String>),
    Comparisons(u64, usize, Result<crate::changes::Page, String>),
    Discarded(Result<(), String>),
    Recording(CancelToken, Result<PathBuf, String>),
    PlaybackEnded(CancelToken, Result<(), String>),
    Detail(u64, Result<Box<Detail>, String>),
    Opened(Result<(SearchReaders, Vec<AppUsageStat>), String>),
    Stats(AppUsageRange, OverviewScope, Result<Box<Insights>, String>),
    Edited(String, Result<(), String>),
    Rows(u64, usize, Result<Vec<HistoryRecord>, String>),
    Count(u64, Result<u32, String>),
}

fn open(db: &Database) -> anyhow::Result<(SearchReaders, Vec<AppUsageStat>)> {
    let settings = db.get_settings()?;
    db.cleanup_history_retention(settings.text_retention_days, settings.audio_retention_days)?;
    let conn = db.connection();
    let path = conn
        .path()
        .ok_or_else(|| anyhow::anyhow!("{}", tr("找不到历史数据库")))?;
    let apps = store::get_app_usage_stats_scoped_in(
        conn,
        &db.get_or_create_device_id()?,
        OverviewScope::Local,
        AppUsageRange::All,
        Local::now().date_naive(),
    )?;
    Ok((SearchReaders::open(Path::new(path))?, apps))
}

fn stats(
    db: &Database,
    range: AppUsageRange,
    scope: OverviewScope,
) -> anyhow::Result<Box<Insights>> {
    let today = Local::now().date_naive();
    let id = db.get_or_create_device_id()?;
    let conn = db.connection();
    Ok(Box::new(Insights {
        activity: store::get_daily_activity_scoped_in(conn, &id, scope, today)?,
        apps: store::get_app_usage_stats_scoped_in(conn, &id, scope, range, today)?,
        models: store::get_model_usage_stats_scoped_in(conn, &id, scope, range, today)?,
    }))
}

impl Request {
    pub fn run(self, db: Result<&Database, String>) -> Reply {
        match self {
            Self::OpenFolder => Reply::Folder(db.and_then(|db| {
                let path = db.recordings_dir();
                crate::audio::archive::directory(path).map_err(|e| e.to_string())?;
                Ok(path.to_owned())
            })),
            Self::Comparisons(key, offset, count) => Reply::Comparisons(
                key,
                offset,
                db.and_then(|_| crate::changes::load(offset, count)),
            ),
            Self::DiscardEdit(id, source) => Reply::Discarded(db.and_then(|_| {
                crate::post_edit::records::delete_record(&id, Some(&source))
                    .map_err(|e| e.to_string())
            })),
            Self::Tracking(enable) => {
                use crate::post_edit::records::{self, Mode};
                let mode = if enable { Mode::Records } else { Mode::Off };
                Reply::Tracking(db.and_then(|_| {
                    records::set_mode(mode)
                        .map(|s| s.mode == Mode::Records)
                        .map_err(|e| e.to_string())
                }))
            }
            Self::Recording(id, token) => Reply::Recording(
                token,
                db.and_then(|db| {
                    db.history_recording(&id)
                        .map_err(|_| tr("找不到这条记录的录音").into())
                }),
            ),
            Self::Detail(key, id, choice) => Reply::Detail(
                key,
                db.and_then(|db| {
                    if let Some(choice) = choice {
                        resolve_edit_conflict_with_parents_in(
                            db.connection(),
                            &id,
                            choice.text.as_deref(),
                            Some(choice.parents),
                        )
                        .map_err(|e| e.to_string())?;
                    }
                    Detail::load(db, &id).map_err(|e| e.to_string())
                }),
            ),
            Self::Open => Reply::Opened(db.and_then(|db| open(db).map_err(|e| e.to_string()))),
            Self::Stats(range, scope) => Reply::Stats(
                range,
                scope,
                db.and_then(|db| stats(db, range, scope).map_err(|e| e.to_string())),
            ),
            Self::Edit { id, text, parents } => {
                let result = db.and_then(|db| {
                    edits::set_final_text_with_parents(db.connection(), &id, &text, Some(parents))
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                });
                Reply::Edited(id, result)
            }
        }
    }
}

pub const PAGE: usize = 20;
#[derive(Clone, Default)]
pub struct Filter {
    pub query: String,
    pub kind: HistoryRecordType,
    pub app: Option<String>,
}

impl Filter {
    pub fn active(&self) -> bool {
        !self.query.is_empty() || self.kind != HistoryRecordType::All || self.app.is_some()
    }

    pub fn load(
        &self,
        readers: &SearchReaders,
        id: u64,
        offset: usize,
        limit: usize,
        debounce: bool,
        bus: crate::Bus,
    ) {
        let readers = readers.clone();
        let filter = self.clone();
        crate::runtime::spawn(async move {
            if debounce {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                if !readers.is_current(id) {
                    return;
                }
            }
            if offset == 0 && filter.active() {
                let counter = readers.clone();
                let tx = bus.clone();
                let f = filter.clone();
                crate::runtime::spawn(async move {
                    let result = counter.count(id, f.query, f.kind, f.app).await;
                    let _ = tx.try_send(crate::Event::Library(Reply::Count(id, result)));
                });
            }
            // One look-ahead record avoids an empty page for exact multiples of 20.
            let rows = readers
                .page(
                    id,
                    (limit + 1) as u32,
                    offset as u32,
                    filter.query,
                    filter.kind,
                    filter.app,
                )
                .await;
            let _ = bus.try_send(crate::Event::Library(Reply::Rows(id, limit, rows)));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use voicex_core::storage::{HISTORY_ERROR_ASR_FAILED, HISTORY_MODE_TRANSLATE_PREFIX};

    #[test]
    #[ignore = "resolves concurrent manual edits in an isolated SQLite database"]
    fn resolution_keeps_unseen_edits_and_can_restore_the_output() {
        let root = tempfile::tempdir().unwrap();
        let db = Database::open(root.path()).unwrap();
        let mut record = HistoryRecord::translated_reading(
            "原始识别".into(),
            "听写输出".into(),
            "测试模型".into(),
        );
        record.mode = "hold".into();
        // An isolated space persists the logical clock, so simultaneous
        // fixture edits have a deterministic ordering without sleeps.
        let device = db.get_or_create_device_id().unwrap();
        store::upsert_sync_space_tx(
            db.connection(),
            "fixture",
            "selfhost",
            "https://sync.invalid",
            "server",
            "test-account",
            &device,
            true,
            true,
            None,
            true,
        )
        .unwrap();
        record.source_device_id = Some(device);
        db.insert_local_history_record(&record).unwrap();
        let edit = |value: &str, parents: Vec<String>| {
            let result = Request::Edit {
                id: record.id.clone(),
                text: value.into(),
                parents,
            }
            .run(Ok(&db));
            assert!(matches!(result, Reply::Edited(_, Ok(()))));
        };
        let detail = |resolution| {
            let result = Request::Detail(3, record.id.clone(), resolution).run(Ok(&db));
            let Reply::Detail(3, result) = result else {
                panic!("wrong detail request")
            };
            result.unwrap()
        };
        edit("第一版", vec![]);
        edit("第二版", vec![]);
        let shown = detail(None);
        assert_eq!(shown.record.edited_text.as_deref(), Some("第二版"));
        assert_eq!(shown.alternatives[0].final_text.as_deref(), Some("第一版"));
        edit("晚到的第三版", vec![]);
        let next = detail(Some(shown.choose(Some(0))));
        assert_eq!(next.record.edited_text.as_deref(), Some("第一版"));
        assert_eq!(next.alternatives.len(), 1);
        assert_eq!(
            next.alternatives[0].final_text.as_deref(),
            Some("晚到的第三版")
        );
        let kept = detail(Some(next.choose(None)));
        assert!(!kept.record.has_edit_conflict);
        assert_eq!(kept.record.edited_text.as_deref(), Some("第一版"));
        let parents = vec![kept.record.active_edit_id.unwrap()];
        edit(&record.text, parents.clone());
        edit("新草稿", parents);
        let restore = detail(None);
        assert_eq!(restore.alternatives[0].final_text, None);
        let restored = detail(Some(restore.choose(Some(0))));
        assert!(!restored.record.has_edit_conflict);
        assert_eq!(restored.record.edited_text, None);
        assert_eq!(restored.record.text, record.text);
        assert_eq!(restored.record.original_text, record.original_text);
        let restores: i64 = db
            .connection()
            .query_row(
                "SELECT COUNT(*) FROM sync_outbox_ops WHERE record_id=?1 AND op_type='history.edit'
             AND op_id='edit:' || ?2",
                [&record.id, restored.record.active_edit_id.as_ref().unwrap()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(restores, 1);
        db.delete_history_record(&record.id).unwrap();
        assert!(matches!(
            Request::Detail(4, record.id, Some(shown.choose(None))).run(Ok(&db)),
            Reply::Detail(4, Err(_))
        ));
    }

    #[test]
    #[ignore = "loads a fixture through a temporary history database"]
    fn playback_uses_only_the_selected_local_recording() {
        let root = tempfile::tempdir().unwrap();
        let db = Database::open(root.path()).unwrap();
        let dir = root.path().join("recordings");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("synthetic.opus");
        let bytes = include_bytes!("../../../src-tauri/provider-probe.ogg");
        std::fs::write(&path, bytes).unwrap();
        let mut row =
            HistoryRecord::translated_reading("原文".into(), "听写".into(), "模型".into());
        row.mode = "hold".into();
        row.audio_path = Some(path.to_str().unwrap().into());
        row.source_device_id = Some(db.get_or_create_device_id().unwrap());
        db.insert_local_history_record(&row).unwrap();
        let request = |id| {
            let token = crate::tts::SessionSlot::default().claim();
            let Reply::Recording(_, result) = Request::Recording(id, token).run(Ok(&db)) else {
                panic!()
            };
            result
        };
        assert!(request("missing".into()).is_err());
        let file = std::fs::File::open(request(row.id.clone()).unwrap()).unwrap();
        let pcm =
            crate::ogg_decoder::decode_ogg_opus(file, opusic_c::SampleRate::Hz48000, || false)
                .unwrap();
        assert_eq!(pcm.len(), (184_906 - 312) * 2);
        assert!(
            crate::ogg_decoder::decode_ogg_opus(
                std::io::Cursor::new(bytes),
                opusic_c::SampleRate::Hz48000,
                || true
            )
            .unwrap()
            .is_empty()
        );
        db.connection()
            .execute(
                "UPDATE history_record SET audio_path=?1",
                [root.path().join("outside.opus").to_str().unwrap()],
            )
            .unwrap();
        assert!(request(row.id).is_err());
    }

    #[tokio::test]
    #[ignore = "creates an isolated SQLite database and exercises both search connections"]
    async fn browsing_and_editing_never_recount_or_replace_the_source() {
        let root = tempfile::tempdir().unwrap();
        let db = Database::open(root.path()).unwrap();
        let device = db.get_or_create_device_id().unwrap();
        let timestamp = Local::now().to_rfc3339();
        for i in 0..63 {
            let mut record = HistoryRecord::translated_reading(
                "源文档".into(),
                format!("输出 {i}"),
                "合成模型".into(),
            );
            record.timestamp = timestamp.clone();
            record.id = format!("row-{i:02}");
            record.source_device_id = Some(device.clone());
            if i != 0 {
                record.mode = if i == 1 {
                    HISTORY_MODE_TRANSLATE_PREFIX
                } else {
                    "hold"
                }
                .into();
                record.target_app_platform = Some("test".into());
                record.target_app_key = Some("editor".into());
                record.target_app_name = Some("合成编辑器".into());
                record.asr_model_name = Some("合成识别".into());
                record.duration_ms = 1200;
            }
            if i == 2 {
                record.error_code = HISTORY_ERROR_ASR_FAILED;
            }
            db.insert_local_history_record(&record).unwrap();
        }
        let Reply::Opened(Ok((readers, apps))) = Request::Open.run(Ok(&db)) else {
            panic!("cannot browse")
        };
        assert_eq!(apps[0].usage_count, 61);
        let id = readers.begin();
        let mut keys = vec![];
        for offset in (0..63).step_by(PAGE) {
            let page = readers
                .page(
                    id,
                    PAGE as u32,
                    offset,
                    String::new(),
                    HistoryRecordType::All,
                    None,
                )
                .await
                .unwrap();
            keys.extend(page.into_iter().map(|r| r.id));
        }
        assert_eq!(
            keys,
            (0..63)
                .rev()
                .map(|i| format!("row-{i:02}"))
                .collect::<Vec<_>>()
        );
        for (kind, n) in [
            (HistoryRecordType::Dictation, 60),
            (HistoryRecordType::Translation, 1),
            (HistoryRecordType::TranslateRead, 1),
            (HistoryRecordType::Failed, 1),
        ] {
            assert_eq!(readers.count(id, "".into(), kind, None).await.unwrap(), n);
        }
        let key = keys[0].clone();
        let edit = Request::Edit {
            id: key.clone(),
            text: "GPUI 100%_完成".into(),
            parents: vec![],
        };
        assert!(matches!(edit.run(Ok(&db)), Reply::Edited(_, Ok(()))));
        let query = "gpui %_ 源文档 62".to_string();
        let app = Some("EDITOR".to_string());
        let next = readers.begin();
        assert!(
            readers
                .count(id, String::new(), HistoryRecordType::All, None)
                .await
                .is_err()
        );
        let rows = readers
            .page(
                next,
                20,
                0,
                query.clone(),
                HistoryRecordType::All,
                app.clone(),
            )
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].text, "输出 62");
        assert_eq!(rows[0].edited_text.as_deref(), Some("GPUI 100%_完成"));
        assert_eq!(
            readers
                .count(next, query.clone(), HistoryRecordType::All, app)
                .await
                .unwrap(),
            1
        );
        let before = stats(&db, AppUsageRange::All, OverviewScope::Local).unwrap();
        assert_eq!(before.activity.days.last().unwrap().usage_count, 61);
        assert_eq!(before.models.asr_models[0].usage_count, 61);
        db.delete_history_record(&key).unwrap();
        assert_eq!(
            db.count_history(&query, HistoryRecordType::All, None)
                .unwrap(),
            0
        );
        let after = stats(&db, AppUsageRange::All, OverviewScope::Local).unwrap();
        assert_eq!(after.activity, before.activity);
        assert_eq!(after.apps, before.apps);
        assert_eq!(after.models, before.models);
    }
}
