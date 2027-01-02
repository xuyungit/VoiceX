//! Only the profile worker reads/writes SQLite. A network request can outlive
//! the settings page, but only its newest subscriber may update the picker.
use super::Engine;
use crate::{
    Bus, Event,
    dictation::Job,
    i18n::tr,
    inputs::Action,
    tts::{
        TtsVoice,
        catalog::{self, Query, Scope},
    },
};
use crossbeam_channel::Sender;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use voicex_core::{
    settings::AppSettings,
    storage::{Database, get_user_config_value_in, set_user_config_value_in},
};

const DAY: i64 = 24 * 60 * 60;

#[derive(Serialize, Deserialize)]
struct Entry {
    fetched: i64,
    voices: Vec<TtsVoice>,
}

fn cache_key(scope: Scope) -> String {
    format!("tts_voices_v1:{}", scope.fingerprint())
}

impl Entry {
    fn read(db: &Database, scope: Scope) -> anyhow::Result<Option<Self>> {
        Ok(
            get_user_config_value_in(db.connection(), &cache_key(scope))?
                .map(|json| serde_json::from_str(&json))
                .transpose()?,
        )
    }

    fn store(&self, db: &Database, scope: Scope) -> anyhow::Result<()> {
        set_user_config_value_in(
            db.connection(),
            &cache_key(scope),
            &serde_json::to_string(self)?,
        )?;
        // Bound account churn without reading every regional catalog into Rust.
        db.connection().execute(
            "DELETE FROM user_config WHERE key IN (
                SELECT key FROM user_config WHERE key GLOB 'tts_voices_v1:*'
                ORDER BY CASE WHEN json_valid(value) THEN json_extract(value, '$.fetched') END DESC,
                         rowid DESC LIMIT -1 OFFSET 32
            )",
            [],
        )?;
        Ok(())
    }

    fn fresh(&self, now: i64) -> bool {
        (0..DAY).contains(&now.saturating_sub(self.fetched))
    }
}

pub struct Request {
    pub id: u64,
    pub engine: Engine,
    pub scope: Scope,
    pub force: bool,
    pub presets: Vec<TtsVoice>,
}

pub struct ResultMessage {
    scope: Scope,
    result: Result<Vec<TtsVoice>, catalog::Error>,
}

#[derive(Default)]
pub struct Catalog {
    pending: HashMap<Scope, (u64, Engine)>,
    // One active catalogue. The worker only reads SQLite on a scope change.
    active: Option<(String, Snapshot)>,
}

pub type Snapshot = std::sync::Arc<std::sync::OnceLock<Vec<TtsVoice>>>;
impl Catalog {
    // Installed voices can change while the app is running. Replace the snapshot
    // on a successful settings refresh without mutating an in-flight read.
    #[cfg(target_os = "macos")]
    pub fn replace_system_voices(&mut self, items: Vec<TtsVoice>) {
        self.active = Some((
            Engine::System.id().into(),
            std::sync::Arc::new(std::sync::OnceLock::from(items)),
        ));
    }

    pub fn snapshot(&mut self, settings: Option<&AppSettings>, db: Option<&Database>) -> Snapshot {
        let Some(s) = settings else {
            return Snapshot::default();
        };
        let scope = Query::from_settings(s).map(|q| q.scope());
        let key = scope
            .map(|sc| sc.fingerprint())
            .unwrap_or_else(|| crate::tts::voice::translate_voice_key(s));
        if let Some((last, rows)) = &self.active
            && last == &key
        {
            return rows.clone();
        }
        let rows = Snapshot::default();
        if let (Some(db), Some(sc)) = (db, scope) {
            match Entry::read(db, sc) {
                Ok(Some(entry)) => {
                    let _ = rows.set(entry.voices);
                }
                Err(err) => log::warn!("Cannot read voice cache: {err}"),
                _ => (),
            }
        }
        self.active = Some((key, rows.clone()));
        rows
    }

    pub fn start(
        &mut self,
        request: Request,
        bus: &Bus,
        settings: Option<&AppSettings>,
        db: Option<&Database>,
        jobs: Sender<Job>,
    ) {
        let Some(query) = self.lookup(&request, bus, settings, db, chrono::Utc::now().timestamp())
        else {
            return;
        };
        let scope = settings.and_then(|s| {
            crate::connection_check::bound(s, &format!("tts:{}", request.engine.id()))
        });
        let bus = bus.clone();
        crate::runtime::spawn(async move {
            let result = query.load(request.presets).await;
            if matches!(result, Err(catalog::Error::Http(401)))
                && let Some(scope) = scope
            {
                crate::connection_check::Issue::InvalidCredentials.send(&bus, scope);
            }
            let _ = jobs.send(Job::VoiceResult(ResultMessage {
                scope: request.scope,
                result,
            }));
        });
    }

    fn lookup(
        &mut self,
        request: &Request,
        bus: &Bus,
        settings: Option<&AppSettings>,
        db: Option<&Database>,
        now: i64,
    ) -> Option<Query> {
        let Request {
            id,
            engine,
            scope,
            force,
            ..
        } = *request;
        let Some(query) = settings
            .and_then(Query::from_settings)
            .filter(|q| q.scope() == scope)
        else {
            let _ = bus.try_send(Event::Inputs(Action::Voices(
                id,
                engine,
                Err(tr("朗读模型已切换，请重新编辑").into()),
            )));
            return None;
        };
        if let Some(db) = db {
            match Entry::read(db, scope) {
                Ok(Some(entry))
                    if !force && entry.fresh(now) && !self.pending.contains_key(&scope) =>
                {
                    let _ =
                        bus.try_send(Event::Inputs(Action::Voices(id, engine, Ok(entry.voices))));
                    return None;
                }
                Ok(Some(entry)) => {
                    let _ = bus.try_send(Event::Inputs(Action::CachedVoices(
                        id,
                        engine,
                        entry.voices,
                    )));
                }
                Ok(None) => (),
                Err(err) => log::warn!("Cannot read voice cache: {err}"),
            }
        }
        self.pending
            .insert(scope, (id, engine))
            .is_none()
            .then_some(query)
    }

    pub fn finish(&mut self, update: ResultMessage, bus: &Bus, db: Option<&Database>) {
        let Some((id, engine)) = self.pending.remove(&update.scope) else {
            return;
        };
        let result = update
            .result
            .map(|voices| {
                if self
                    .active
                    .as_ref()
                    .is_some_and(|(k, _)| *k == update.scope.fingerprint())
                {
                    self.active = None;
                }
                let entry = Entry {
                    fetched: chrono::Utc::now().timestamp(),
                    voices,
                };
                if let Some(db) = db
                    && let Err(err) = entry.store(db, update.scope)
                {
                    log::warn!("Cannot save voice cache: {err}");
                }
                entry.voices
            })
            .map_err(voice_error);
        let _ = bus.try_send(Event::Inputs(Action::Voices(id, engine, result)));
    }
}

fn voice_error(error: catalog::Error) -> String {
    use catalog::Error;
    match error {
        Error::Region => tr("请输入有效的 Azure 区域，例如 eastus").into(),
        Error::Http(401 | 403) => tr("音色查询未获授权，请检查密钥、服务地域和权限。").into(),
        Error::Http(code) => tr_format!(
            "音色查询失败（HTTP {code}），请刷新重试。",
            "Voice lookup failed (HTTP {code}). Refresh to retry."
        ),
        Error::Timeout => tr("音色查询超时，请刷新重试。").into(),
        Error::Network | Error::Invalid => tr("无法加载音色列表，请刷新重试").into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(s: &AppSettings, id: u64) -> Request {
        Request {
            id,
            engine: Engine::from_settings(s).unwrap(),
            scope: Query::from_settings(s).unwrap().scope(),
            force: false,
            presets: vec![],
        }
    }

    fn rows() -> Vec<TtsVoice> {
        vec![TtsVoice {
            secondary: Vec::new(),
            id: "one".into(),
            name: "One".into(),
            language: "en-US".into(),
        }]
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn refreshing_installed_voices_only_changes_future_reads() {
        let s = AppSettings {
            tts_provider_type: Engine::System.id().into(),
            ..Default::default()
        };
        let mut catalog = Catalog::default();
        let old = catalog.snapshot(Some(&s), None);
        old.set(vec![]).unwrap();
        catalog.replace_system_voices(rows());
        assert_eq!(catalog.snapshot(Some(&s), None).get(), Some(&rows()));
        assert!(old.get().unwrap().is_empty());
    }

    #[test]
    fn edge_survives_reopen_and_serves_stale_voices_while_one_refresh_runs() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path()).unwrap();
        let s = AppSettings {
            tts_provider_type: Engine::Edge.id().into(),
            ..Default::default()
        };
        let (bus, rx) = async_channel::unbounded();
        let mut catalog = Catalog::default();
        let mut r = request(&s, 1);
        assert!(catalog.lookup(&r, &bus, Some(&s), Some(&db), 0).is_some());
        assert!(rx.is_empty());
        catalog.finish(
            ResultMessage {
                scope: r.scope,
                result: Ok(rows()),
            },
            &bus,
            Some(&db),
        );
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::Inputs(Action::Voices(1, Engine::Edge, Ok(_))))
        ));
        db.close().unwrap();
        let db = Database::open(dir.path()).unwrap();
        let fetched = Entry::read(&db, r.scope).unwrap().unwrap().fetched;
        let mut catalog = Catalog::default();
        r.id = 2;
        assert!(
            catalog
                .lookup(&r, &bus, Some(&s), Some(&db), fetched + DAY - 1)
                .is_none()
        );
        assert!(
            matches!(rx.try_recv(),Ok(Event::Inputs(Action::Voices(2,Engine::Edge,Ok(v)))) if v==rows())
        );
        for id in [3, 4] {
            r.id = id;
            assert_eq!(
                catalog
                    .lookup(&r, &bus, Some(&s), Some(&db), fetched + DAY)
                    .is_some(),
                id == 3
            );
            assert!(
                matches!(rx.try_recv(),Ok(Event::Inputs(Action::CachedVoices(n,Engine::Edge,v))) if id==n && v==rows())
            );
        }
        catalog.finish(
            ResultMessage {
                scope: r.scope,
                result: Err(catalog::Error::Timeout),
            },
            &bus,
            Some(&db),
        );
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::Inputs(Action::Voices(4, Engine::Edge, Err(_))))
        ));
        let retained = Entry::read(&db, r.scope).unwrap().unwrap();
        assert_eq!(retained.fetched, fetched);
        assert_eq!(retained.voices, rows());
        r.force = true;
        assert!(
            catalog
                .lookup(&r, &bus, Some(&s), Some(&db), fetched + 1)
                .is_some()
        );
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::Inputs(Action::CachedVoices(_, _, _)))
        ));
    }

    #[test]
    fn account_switches_isolate_cached_results_and_do_not_persist_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path()).unwrap();
        let mut s = AppSettings {
            tts_provider_type: Engine::Azure.id().into(),
            azure_tts_region: "eastus".into(),
            azure_tts_api_key: "private-key-1".into(),
            aliyun_tts_api_key: "private-key-2".into(),
            ..Default::default()
        };
        let saved = request(&s, 1).scope;
        Entry {
            fetched: 1,
            voices: rows(),
        }
        .store(&db, saved)
        .unwrap();
        let check_miss =
            |s: &AppSettings| assert!(Entry::read(&db, request(s, 2).scope).unwrap().is_none());
        s.azure_tts_region = "eastasia".into();
        check_miss(&s);
        s.azure_tts_region = "eastus".into();
        s.azure_tts_api_key = "another-account".into();
        check_miss(&s);
        s.tts_provider_type = Engine::Aliyun.id().into();
        s.aliyun_tts_model = crate::tts::aliyun::MODEL_COSYVOICE_V35.into();
        let empty = request(&s, 3).scope;
        Entry {
            fetched: 1,
            voices: vec![],
        }
        .store(&db, empty)
        .unwrap();
        s.aliyun_tts_model = crate::tts::aliyun::MODEL_COSYVOICE.into();
        check_miss(&s);
        for scope in [empty, saved] {
            let key = cache_key(scope);
            let value = get_user_config_value_in(db.connection(), &key)
                .unwrap()
                .unwrap();
            assert!(!key.contains("private-key") && !value.contains("private-key"));
        }
        assert!(Entry::read(&db, empty).unwrap().unwrap().voices.is_empty());
        assert_eq!(Entry::read(&db, saved).unwrap().unwrap().voices, rows());
    }
}
