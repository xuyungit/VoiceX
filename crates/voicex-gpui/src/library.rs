//! Requests for the Lab database worker. Full-text scans run separately on
//! the same read-only, cancellable connections used by the original shell.
use chrono::Local;
use std::path::Path;
use voicex_core::{
    storage::{
        AppUsageRange, AppUsageStat, DailyActivityResponse, Database, HistoryRecord,
        HistoryRecordType, edits, history_search::SearchReaders,
    },
    sync_v2::store::{self, ModelUsageResponse, OverviewScope},
};

pub struct Insights {
    pub activity: DailyActivityResponse,
    pub apps: Vec<AppUsageStat>,
    pub models: ModelUsageResponse,
}

pub enum Request {
    Open,
    Stats(AppUsageRange),
    Edit {
        id: String,
        text: String,
        parents: Vec<String>,
    },
}

pub enum Reply {
    Opened(Result<(SearchReaders, Vec<AppUsageStat>), String>),
    Stats(AppUsageRange, Result<Box<Insights>, String>),
    Edited(String, Result<(), String>),
    Rows(u64, usize, Result<Vec<HistoryRecord>, String>),
    Count(u64, Result<u32, String>),
}

fn open(db: &Database) -> anyhow::Result<(SearchReaders, Vec<AppUsageStat>)> {
    let conn = db.connection();
    let path = conn
        .path()
        .ok_or_else(|| anyhow::anyhow!("找不到历史数据库"))?;
    let apps = store::get_app_usage_stats_scoped_in(
        conn,
        &db.get_or_create_device_id()?,
        OverviewScope::Local,
        AppUsageRange::All,
        Local::now().date_naive(),
    )?;
    Ok((SearchReaders::open(Path::new(path))?, apps))
}

fn stats(db: &Database, range: AppUsageRange) -> anyhow::Result<Box<Insights>> {
    let today = Local::now().date_naive();
    let id = db.get_or_create_device_id()?;
    let conn = db.connection();
    Ok(Box::new(Insights {
        activity: store::get_daily_activity_scoped_in(conn, &id, OverviewScope::Local, today)?,
        apps: store::get_app_usage_stats_scoped_in(conn, &id, OverviewScope::Local, range, today)?,
        models: store::get_model_usage_stats_scoped_in(
            conn,
            &id,
            OverviewScope::Local,
            range,
            today,
        )?,
    }))
}

impl Request {
    pub fn run(self, db: Result<&Database, String>) -> Reply {
        match self {
            Self::Open => Reply::Opened(db.and_then(|db| open(db).map_err(|e| e.to_string()))),
            Self::Stats(range) => Reply::Stats(
                range,
                db.and_then(|db| stats(db, range).map_err(|e| e.to_string())),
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
        let before = stats(&db, AppUsageRange::All).unwrap();
        assert_eq!(before.activity.days.last().unwrap().usage_count, 61);
        assert_eq!(before.models.asr_models[0].usage_count, 61);
        db.delete_history_record(&key).unwrap();
        assert_eq!(
            db.count_history(&query, HistoryRecordType::All, None)
                .unwrap(),
            0
        );
        let after = stats(&db, AppUsageRange::All).unwrap();
        assert_eq!(after.activity, before.activity);
        assert_eq!(after.apps, before.apps);
        assert_eq!(after.models, before.models);
    }
}
