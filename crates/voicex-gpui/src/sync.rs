//! Settings actions for VoiceX and the isolated Lab. This module has no GPUI dependency so
//! the loopback suite can drive the same commands against a real server.
use anyhow::{Result, bail, ensure};
use std::{net::SocketAddrV4, sync::Arc};
use tokio::sync::{Notify, mpsc, oneshot};
use voicex_core::sync_v2::background::Schedule;
use voicex_core::{
    storage::{Database, StorageError},
    sync_v2::{
        controls,
        credentials::CredentialStore,
        crypto::{MasterKey, decode_sync_invite},
        device,
        engine::{self, DeviceInviteResult, SyncV2StatusSnapshot},
        knowledge, store,
        transport::SelfHostTransport,
    },
};
use voicex_sync_protocol::SyncDomain;

#[derive(Clone)]
pub enum Action {
    Status,
    Pair {
        setup: Option<(String, String)>,
        code: String,
        name: String,
        history: bool,
        edits: bool,
    },
    Sync,
    Invite,
    Reveal,
    Scope(bool, bool),
    Import,
    Knowledge(SyncDomain, bool),
    Resolve {
        domain: SyncDomain,
        key: String,
        selected: String,
        expected: Vec<String>,
    },
    Remove(String),
    Disconnect,
}

pub struct Request {
    pub space: Option<String>,
    pub action: Action,
}

pub enum Outcome {
    Loaded,
    Paired(Option<String>),
    Synced,
    Imported(usize),
    Invite(DeviceInviteResult),
    Key(String),
    Removed,
    Disconnected,
}

pub struct Reply {
    pub status: SyncV2StatusSnapshot,
    pub knowledge: knowledge::Status,
    pub result: Result<Outcome, String>,
    pub sync_error: Option<String>,
    pub reload: bool,
}

pub const LOOPBACK_ONLY: &str = "Lab only accepts http://127.0.0.1:PORT";

fn transport(url: &str) -> Result<SelfHostTransport> {
    // The standalone loopback test harness includes this module directly.
    #[cfg(not(test))]
    if crate::profile::DAILY {
        return Ok(SelfHostTransport::new(url, env!("CARGO_PKG_VERSION"))?);
    }
    let Some(address) = url
        .strip_prefix("http://")
        .and_then(|s| s.trim_end_matches('/').parse::<SocketAddrV4>().ok())
        .filter(|s| *s.ip() == std::net::Ipv4Addr::LOCALHOST && s.port() != 0)
    else {
        bail!(LOOPBACK_ONLY)
    };
    Ok(SelfHostTransport::with_client_builder(
        &format!("http://{address}"),
        env!("CARGO_PKG_VERSION"),
        || {
            reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
        },
    )?)
}

// One worker owns the client, HTTP session and SQLite connection. Manual commands
// and automatic cycles must never race an in-progress scope change or disconnect.
pub struct Worker {
    wake: Arc<Notify>,
    requests: mpsc::UnboundedSender<Request>,
    cancel: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Worker {
    pub fn start(
        db: Database,
        fingerprint: &str,
        mut started: impl FnMut() + Send + 'static,
        mut emit: impl FnMut(bool, Result<Reply>) + Send + 'static,
    ) -> Result<Self> {
        let client = Client::new(db, fingerprint)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let wake = client.wake.clone();
        let (requests, rx) = mpsc::unbounded_channel();
        let (cancel, quit) = oneshot::channel();
        let thread = std::thread::Builder::new()
            .name("voicex-sync".into())
            .spawn(move || {
                runtime.block_on(async move {
                    tokio::select! {
                        biased;
                        _ = quit => {},
                        _ = client.serve(rx, &mut started, &mut emit) => {},
                    }
                })
            })?;
        Ok(Self {
            wake,
            requests,
            cancel: Some(cancel),
            thread: Some(thread),
        })
    }

    pub fn send(&self, request: Request) -> Result<()> {
        self.requests
            .send(request)
            .map_err(|_| anyhow::anyhow!("Sync worker stopped"))
    }

    pub fn changed(&self) {
        self.wake.notify_one();
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(());
        }
        if let Some(thread) = self.thread.take() {
            if thread.join().is_err() {
                log::error!("Sync worker panicked");
            }
        }
    }
}

struct Link {
    space: String,
    http: SelfHostTransport,
    schedule: Schedule,
}

struct Client<D> {
    db: D,
    creds: CredentialStore,
    id: String,
    wake: Arc<Notify>,
    link: Option<Link>,
}

impl<D: std::borrow::Borrow<Database>> Client<D> {
    fn new(db: D, fingerprint: &str) -> Result<Self> {
        let store = db.borrow();
        let dir = store
            .recordings_dir()
            .parent()
            .expect("database owns recordings directory");
        let identity =
            device::reconcile_startup_device_identity_in(store.connection(), dir, fingerprint)?;
        let creds = CredentialStore::in_data_dir(dir);
        Ok(Self {
            db,
            creds,
            id: identity.device_id,
            wake: Arc::new(Notify::new()),
            link: None,
        })
    }

    fn connect(&mut self) -> Result<()> {
        self.link = None;
        let Some(space) = store::active_space_in(self.db.borrow().connection())?
            .filter(|s| s.scope_config().enabled)
        else {
            return Ok(());
        };
        if space.device_id != self.id {
            log::warn!("Active sync device changed");
            return Ok(());
        }
        let http = transport(&space.server_url)?;
        let creds = self
            .creds
            .get(&space.space_id)?
            .ok_or_else(|| anyhow::anyhow!("Missing local sync credentials"))?;
        let schedule = Schedule::start(http.clone(), creds.device_token, self.wake.clone());
        self.link = Some(Link {
            space: space.space_id,
            http,
            schedule,
        });
        Ok(())
    }

    fn active_transport(&self, space: &str, url: &str) -> Result<SelfHostTransport> {
        if let Some(link) = self.link.as_ref().filter(|l| l.space == space) {
            return Ok(link.http.clone());
        }
        transport(url)
    }

    async fn serve(
        mut self,
        mut rx: mpsc::UnboundedReceiver<Request>,
        started: &mut impl FnMut(),
        emit: &mut impl FnMut(bool, Result<Reply>),
    ) {
        let mut reconnect = Some(tokio::time::Instant::now());
        let mut delay = 2;
        loop {
            let (automatic, req) = tokio::select! {
                biased;
                request=rx.recv()=>match request {Some(r)=>(false,r),None=>break},
                _ = async { if let Some(at) = reconnect { tokio::time::sleep_until(at).await; } }, if reconnect.is_some() => {
                    match self.connect() {
                        Ok(()) => reconnect = None,
                        Err(e) => {
                            emit(true, Err(e));
                            reconnect = Some(tokio::time::Instant::now() + std::time::Duration::from_secs(delay));
                            delay = (delay * 2).min(60);
                        }
                    }
                    continue;
                },
                space=async{
                    let Some(link)=&self.link else {return std::future::pending().await};
                    link.schedule.wait().await;
                    link.space.clone()
                }=>(true,Request{space:Some(space),action:Action::Sync}),
            };
            if automatic {
                started();
            }
            let result = self.execute(req, automatic).await;
            match &result {
                Ok(r)
                    if !r.status.configured
                        || matches!(r.status.status.as_str(), "revoked" | "disabled") =>
                {
                    self.link = None;
                    reconnect = None;
                    delay = 2;
                }
                Ok(r) if self.link.is_some() && (!automatic || r.result.is_ok()) => {
                    reconnect = None;
                    delay = 2;
                }
                _ if automatic
                    || self.link.is_none()
                        && result.as_ref().is_ok_and(|r| r.sync_error.is_some()) =>
                {
                    // No completed schedule tick (e.g. SQLITE_BUSY). Re-read the
                    // active identity before retrying, without blocking manual actions.
                    self.link = None;
                    reconnect =
                        Some(tokio::time::Instant::now() + std::time::Duration::from_secs(delay));
                    delay = (delay * 2).min(60);
                }
                _ => {}
            }
            emit(automatic, result);
        }
    }

    async fn execute(&mut self, request: Request, automatic: bool) -> Result<Reply> {
        let mut reload = !automatic
            && !matches!(
                request.action,
                Action::Status | Action::Reveal | Action::Invite
            );
        let result = self.apply(request).await;
        let mut sync_error = None;
        if matches!(
            result,
            Ok(Outcome::Paired(_) | Outcome::Synced | Outcome::Imported(_))
        ) {
            if self.link.is_none() || matches!(result, Ok(Outcome::Paired(_))) {
                if let Err(e) = self.connect() {
                    sync_error = Some(e.to_string());
                }
            }
            if let Some(link) = &mut self.link {
                let db = self.db.borrow();
                let generation = engine::knowledge_generation();
                let before = store::active_space_in(db.connection())?;
                let cycle = engine::sync_once(
                    |op| op(db.connection()),
                    &self.creds,
                    &link.http,
                    db.get_settings()?.text_retention_days,
                    db.recordings_dir(),
                )
                .await;
                link.schedule.finished(&cycle);
                reload |= engine::knowledge_generation() != generation;
                match cycle {
                    Ok(s) => {
                        reload |=
                            s.stats_pulled + s.history_pulled + s.edits_pulled + s.knowledge_pulled
                                > 0
                    }
                    Err(e) => {
                        // A later page can fail after earlier pages were committed.
                        let after = store::active_space_in(db.connection())?;
                        if let (Some(a), Some(b)) = (before, after) {
                            reload |= a.history_cursor != b.history_cursor
                                || a.edits_cursor != b.edits_cursor
                                || a.stats_cursor != b.stats_cursor
                                || a.scope_config().enabled != b.scope_config().enabled;
                        }
                        sync_error = Some(e.to_string());
                    }
                }
            }
        }
        let conn = self.db.borrow().connection();
        Ok(Reply {
            status: engine::get_status_snapshot_in(conn, &self.creds, &self.id)?,
            knowledge: knowledge::status(conn)?,
            result: result.map_err(|e| e.to_string()),
            sync_error,
            reload,
        })
    }
    fn with_db(
        &self,
        op: &dyn Fn(&rusqlite::Connection) -> Result<(), StorageError>,
    ) -> Result<(), StorageError> {
        op(self.db.borrow().connection())
    }

    async fn apply(&self, request: Request) -> Result<Outcome> {
        use Action::*;
        if matches!(request.action, Status) {
            return Ok(Outcome::Loaded);
        }
        let conn = self.db.borrow().connection();
        let active = store::active_space_in(conn)?.filter(|s| s.scope_config().enabled);
        if let Pair {
            setup,
            code,
            name,
            history,
            edits,
        } = request.action
        {
            ensure!(active.is_none(), "This device is already paired");
            let code = code.trim();
            let name = name.trim();
            ensure!(!name.is_empty() && !code.is_empty(), "Missing sync details");
            let paired = if let Some((server, key)) = setup {
                let server = server.trim();
                let http = transport(server)?;
                let key = key.trim();
                if !key.is_empty() {
                    MasterKey::from_recovery_key(key)?;
                }
                engine::pair_space(
                    |f| self.with_db(f),
                    &self.creds,
                    &http,
                    server,
                    code,
                    &self.id,
                    name,
                    (!key.is_empty()).then_some(key),
                    history,
                    history && edits,
                )
                .await?
            } else {
                let invite = decode_sync_invite(code)?;
                let http = transport(&invite.server_url)?;
                engine::join_space_with_invite(
                    |f| self.with_db(f),
                    &self.creds,
                    &http,
                    code,
                    &self.id,
                    name,
                    history,
                    history && edits,
                )
                .await?
            };
            return Ok(Outcome::Paired(
                paired
                    .generated_new_recovery_key
                    .then_some(paired.recovery_key),
            ));
        }
        let space = active
            .filter(|s| request.space.as_ref() == Some(&s.space_id) && s.device_id == self.id)
            .ok_or_else(|| anyhow::anyhow!("Active sync space changed"))?;
        let id = &space.space_id;
        let credentials = || {
            self.creds
                .get(id)?
                .ok_or_else(|| anyhow::anyhow!("Missing local sync credentials"))
        };
        match request.action {
            Scope(history, edits) => {
                controls::update_scope(conn, id, history, edits)?;
            }
            Knowledge(domain, enabled) => controls::mutate_knowledge(conn, id, domain, |tx| {
                knowledge::set_enabled(tx, id, domain, enabled)
            })?,
            Resolve {
                domain,
                key,
                selected,
                expected,
            } => controls::mutate_knowledge(conn, id, domain, |tx| {
                knowledge::resolve(tx, id, domain, key, &selected, expected)
            })?,
            Import => return Ok(Outcome::Imported(engine::import_existing_edits_in(conn)?)),
            Reveal => return Ok(Outcome::Key(credentials()?.recovery_key)),
            Invite => {
                let http = self.active_transport(id, &space.server_url)?;
                return Ok(Outcome::Invite(
                    engine::create_device_invite(|f| self.with_db(f), &self.creds, &http, None)
                        .await?,
                ));
            }
            Remove(device) => {
                ensure!(device != self.id, "Use disconnect on this device");
                self.active_transport(id, &space.server_url)?
                    .remove_device(&credentials()?.device_token, &device)
                    .await?;
                controls::record_removal(conn, id, &device)?;
                return Ok(Outcome::Removed);
            }
            Disconnect => {
                controls::disconnect(conn, id)?;
                return Ok(Outcome::Disconnected);
            }
            Sync => {}
            Status | Pair { .. } => unreachable!(),
        }
        Ok(Outcome::Synced)
    }
}

#[cfg(test)]
#[allow(dead_code)] // Used by the separate sync-lab test harness.
pub async fn execute(db: &Database, fingerprint: &str, request: Request) -> Result<Reply> {
    Client::new(db, fingerprint)?.execute(request, false).await
}

#[cfg(test)]
mod tests {
    #[test]
    fn sync_lab_rejects_remote_or_ambiguous_endpoints() {
        for url in [
            "https://example.invalid",
            "http://127.0.0.1:9000@host",
            "http://localhost:9000",
            "http://127.0.0.1:8000/proxy",
        ] {
            assert!(super::transport(url).is_err());
        }
    }
}
