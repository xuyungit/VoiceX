//! Opt-in integration test. No application directory, production endpoint or OS device identity.
use super::{Action, Outcome, Reply, Request, Worker, execute, transport};
use rusqlite::Connection;
use std::{net::SocketAddr, path::Path, time::Duration};
use tokio::net::TcpListener;
use voicex_core::{
    local_asr::dictation_record,
    storage::{Database, StorageError, TtsCounters, edits},
    sync_v2::{
        credentials::CredentialStore,
        crypto::{EnvelopeContext, MasterKey, decrypt_envelope},
        engine::{self, SyncEngineError},
        store::{self, OverviewScope},
        transport::{SelfHostTransport, TransportError},
    },
};
use voicex_sync_protocol::SyncDomain;
use voicex_sync_server::{api, db};

struct Device {
    db: Database,
    creds: CredentialStore,
    id: String,
}

impl Device {
    fn open(path: &Path) -> Self {
        let db = Database::open(path).unwrap();
        Self {
            id: db.get_or_create_device_id().unwrap(),
            creds: CredentialStore::in_data_dir(path),
            db,
        }
    }

    fn with_db(
        &self,
        f: &dyn Fn(&Connection) -> Result<(), StorageError>,
    ) -> Result<(), StorageError> {
        f(self.db.connection())
    }

    async fn sync(
        &self,
        server: &SelfHostTransport,
    ) -> Result<engine::SyncCycleSummary, SyncEngineError> {
        engine::sync_once(
            |f| self.with_db(f),
            &self.creds,
            server,
            0,
            self.db.recordings_dir(),
        )
        .await
    }

    fn status(&self) -> engine::SyncV2StatusSnapshot {
        engine::get_status_snapshot_in(self.db.connection(), &self.creds, &self.id).unwrap()
    }

    async fn command(&self, action: Action) -> Outcome {
        let request = Request {
            space: self.status().space_id,
            action,
        };
        let reply = execute(&self.db, "synthetic-host", request).await.unwrap();
        assert_eq!(reply.sync_error, None);
        assert_eq!(reply.status.device_id, self.id);
        assert_eq!(reply.knowledge.space_id, reply.status.space_id);
        reply.result.unwrap()
    }
}

#[tokio::test]
async fn encrypted_two_device_round_trip() {
    tokio::time::timeout(Duration::from_secs(30), round_trip())
        .await
        .unwrap();
}

// Exercise offline repair against real encrypted envelopes without touching a paired device.
fn check_repair(root: &Path, db: &Database, id: &str, recovery_key: &str) {
    use voicex_core::sync_v2::repair::{RepairConfig, run_repair};

    let mut cfg = RepairConfig {
        server_v2_db: root.join("server.db"),
        in_device_db: root.join("damaged.db"),
        out_device_db: root.join("repaired.db"),
        recovery_key_file: root.join("key"),
        replay_history_within_retention: true,
    };
    db.connection()
        .execute("VACUUM INTO ?1", [cfg.in_device_db.to_str().unwrap()])
        .unwrap();
    let damaged = Connection::open(&cfg.in_device_db).unwrap();
    for table in ["history_edit_versions", "history_record"] {
        damaged
            .execute(&format!("DELETE FROM {table}"), [])
            .unwrap();
    }
    drop(damaged);
    std::fs::write(
        &cfg.recovery_key_file,
        MasterKey::generate().to_recovery_key(),
    )
    .unwrap();
    assert!(matches!(
        run_repair(&cfg),
        Err(StorageError::InvalidInput(_))
    ));
    assert!(!cfg.out_device_db.exists());
    std::fs::write(&cfg.recovery_key_file, recovery_key).unwrap();
    for backfilled in [1, 0] {
        let report = run_repair(&cfg).unwrap();
        assert_eq!(report.history_records_backfilled, backfilled);
        assert_eq!(
            report.before.local_recording_count,
            report.after.local_recording_count
        );
        let restored = Connection::open(&cfg.out_device_db).unwrap();
        let text: String = restored
            .query_row(
                "SELECT edited_text FROM history_record WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(text, "合并结果");
        cfg.in_device_db.clone_from(&cfg.out_device_db);
    }
}

async fn round_trip() {
    let root = tempfile::tempdir().unwrap();
    let pool = db::open_pool(root.path().join("server.db").to_str().unwrap())
        .await
        .unwrap();
    let server_id = db::ensure_server_id(&pool).await.unwrap();
    let account = db::create_account(&pool, "loopback", 8 << 20)
        .await
        .unwrap();
    let code = db::create_pairing_code(&pool, &account.account_id, 5)
        .await
        .unwrap();
    let server = TestServer::start(
        api::AppState::new(pool.clone(), server_id),
        "127.0.0.1:0".parse().unwrap(),
    )
    .await;
    let url = format!("http://{}", server.address);
    let http = transport(&url).unwrap();

    let dir_a = tempfile::tempdir_in(root.path()).unwrap();
    let dir_b = tempfile::tempdir_in(root.path()).unwrap();
    let a = Device::open(dir_a.path());
    let b = Device::open(dir_b.path());
    assert!(matches!(a.command(Action::Status).await, Outcome::Loaded));
    let Outcome::Paired(Some(recovery_key)) = a
        .command(Action::Pair {
            setup: Some((url.clone(), String::new())),
            code: code.pairing_code,
            name: "Lab A".into(),
            history: true,
            edits: true,
        })
        .await
    else {
        panic!("expected a new space")
    };
    let Outcome::Key(backup) = a.command(Action::Reveal).await else {
        panic!()
    };
    assert!(backup == recovery_key);
    assert!(matches!(
        a.command(Action::Import).await,
        Outcome::Imported(0)
    ));
    let pair = a.status();
    let Outcome::Invite(invite) = a.command(Action::Invite).await else {
        panic!()
    };
    b.command(Action::Pair {
        setup: None,
        code: invite.invite_code,
        name: "Lab B".into(),
        history: false,
        edits: false,
    })
    .await;
    assert_eq!(pair.space_id, b.status().space_id);
    assert_ne!(a.id, b.id);

    // No background worker. A commits offline, closes and reopens before its first push.
    let mut record = dictation_record("合成听写".into(), 1400, "fixture".into());
    let id = record.id.clone();
    std::fs::create_dir_all(a.db.recordings_dir()).unwrap();
    let audio = a.db.recordings_dir().join(format!("{id}.wav"));
    std::fs::write(&audio, b"synthetic recording").unwrap();
    record.audio_path = Some(audio.to_str().unwrap().into());
    assert!(a.db.persist_record(record).unwrap());
    a.db.close().unwrap();
    let a = Device::open(dir_a.path());
    assert_eq!(a.status().pending_ops_count, 1);
    assert_eq!(a.sync(&http).await.unwrap().ops_pushed, 1);
    assert_eq!(a.status().pending_ops_count, 0);

    // Inspect what the real server stored, independently of B's local projection.
    let page = db::pull_envelopes(
        &pool,
        pair.account_id.as_deref().unwrap(),
        SyncDomain::History,
        0,
        None,
    )
    .await
    .unwrap();
    let [item] = page.items.as_slice() else {
        panic!("expected one encrypted history item")
    };
    let context = EnvelopeContext {
        account_id: pair.account_id.as_deref().unwrap(),
        space_id: pair.space_id.as_deref().unwrap(),
        domain: item.domain,
        object_id: &item.object_id,
        revision: item.revision,
        op_id: &item.op_id,
    };
    let open = |key: &MasterKey| decrypt_envelope(key, context, &item.nonce, &item.ciphertext);
    assert!(open(&MasterKey::generate()).is_err());
    let key = MasterKey::from_recovery_key(&recovery_key).unwrap();
    let plaintext = String::from_utf8(open(&key).unwrap()).unwrap();
    assert!(plaintext.contains("合成听写"));
    assert!(!plaintext.contains("audioPath") && !plaintext.contains(".wav"));

    b.db.record_tts_usage(
        &b.id,
        &TtsCounters {
            read_count: 1,
            characters: 5,
            ..Default::default()
        },
    )
    .unwrap();
    b.command(Action::Sync).await;
    assert!(matches!(
        b.db.history_record(&id),
        Err(StorageError::NotFound(_))
    ));
    a.sync(&http).await.unwrap();
    for d in [&a, &b] {
        let stats =
            store::get_overview_usage_stats_in(d.db.connection(), &d.id, OverviewScope::All)
                .unwrap();
        assert_eq!((stats.total_recording_count, stats.tts.read_count), (1, 1));
    }

    // A dictionary change can be pending even when history sharing is off.
    b.command(Action::Knowledge(SyncDomain::Dictionary, true))
        .await;
    a.command(Action::Knowledge(SyncDomain::Dictionary, true))
        .await;
    let private = dictation_record("仅本机".into(), 700, "fixture".into());
    let private_id = private.id.clone();
    assert!(b.db.persist_record(private).unwrap());
    assert_eq!(b.status().pending_ops_count, 0);
    let mut settings = b.db.get_settings().unwrap();
    settings.dictionary_text = "独立词条".into();
    b.db.save_settings(&settings).unwrap();
    assert_eq!(b.status().pending_ops_count, 1);
    b.sync(&http).await.unwrap();
    a.sync(&http).await.unwrap();
    assert_eq!(b.status().pending_ops_count, 0);
    assert!(
        a.db.get_settings()
            .unwrap()
            .dictionary_text
            .contains("独立词条")
    );
    assert!(matches!(
        a.db.history_record(&private_id),
        Err(StorageError::NotFound(_))
    ));

    b.command(Action::Scope(true, true)).await;
    let remote = b.db.history_record(&id).unwrap();
    assert_eq!(remote.text, "合成听写");
    assert!(remote.audio_path.is_none() && audio.is_file());
    for (d, text) in [(&a, "编辑甲"), (&b, "编辑乙")] {
        edits::set_final_text_with_parents(d.db.connection(), &id, text, None).unwrap();
    }
    let mut settings = a.db.get_settings().unwrap();
    settings.dictionary_text = "合成词条".into();
    a.db.save_settings(&settings).unwrap();
    a.sync(&http).await.unwrap();
    b.sync(&http).await.unwrap();
    a.sync(&http).await.unwrap();
    assert!(
        b.db.get_settings()
            .unwrap()
            .dictionary_text
            .contains("合成词条")
    );
    for d in [&a, &b] {
        assert!(d.db.history_record(&id).unwrap().has_edit_conflict);
    }
    assert!(matches!(
        a.db.history_record(&private_id),
        Err(StorageError::NotFound(_))
    ));
    engine::resolve_edit_conflict_in(b.db.connection(), &id, Some("合并结果")).unwrap();
    b.sync(&http).await.unwrap();
    a.sync(&http).await.unwrap();
    let resolved = a.db.history_record(&id).unwrap();
    assert!(!resolved.has_edit_conflict);
    assert_eq!(resolved.edited_text.as_deref(), Some("合并结果"));
    check_repair(root.path(), &a.db, &id, &recovery_key);
    b.db.delete_history_record(&id).unwrap();
    b.sync(&http).await.unwrap();
    a.sync(&http).await.unwrap();
    assert!(matches!(
        a.db.history_record(&id),
        Err(StorageError::NotFound(_))
    ));
    assert!(!audio.exists());

    // Two offline edits to one prompt. Choose the version from the exact set the UI saw.
    use voicex_core::sync_v2::knowledge;
    for d in [&a, &b] {
        d.command(Action::Knowledge(SyncDomain::Prompts, true))
            .await;
    }
    for (d, text) in [(&a, "自定义甲"), (&b, "自定义乙")] {
        let mut settings = d.db.get_settings().unwrap();
        settings.llm_prompt_template = text.into();
        d.db.save_settings(&settings).unwrap();
    }
    a.command(Action::Sync).await;
    b.command(Action::Sync).await;
    let state = knowledge::status(b.db.connection()).unwrap();
    let [conflict] = state.conflicts.as_slice() else {
        panic!("missing prompt conflict")
    };
    let selected = conflict
        .versions
        .iter()
        .find(|v| matches!(&v.value,Some(knowledge::Item::Prompt(text)) if text=="自定义乙"))
        .unwrap();
    b.command(Action::Resolve {
        domain: conflict.domain,
        key: conflict.key.clone(),
        selected: selected.id.clone(),
        expected: conflict.versions.iter().map(|v| v.id.clone()).collect(),
    })
    .await;
    a.command(Action::Sync).await;
    for d in [&a, &b] {
        assert!(
            knowledge::status(d.db.connection())
                .unwrap()
                .conflicts
                .is_empty()
        );
        assert_eq!(d.db.get_settings().unwrap().llm_prompt_template, "自定义乙");
    }

    a.command(Action::Remove(b.id.clone())).await;
    assert!(matches!(
        b.sync(&http).await,
        Err(SyncEngineError::Transport(TransportError::DeviceRevoked(_)))
    ));
    assert_eq!(b.status().status, "revoked");
    assert_eq!(a.sync(&http).await.unwrap().ops_pushed, 0);
    a.command(Action::Disconnect).await;
    assert!(!a.status().configured);
    let code = db::create_pairing_code(&pool, &account.account_id, 5)
        .await
        .unwrap();
    assert!(matches!(
        a.command(Action::Pair {
            setup: Some((url, recovery_key)),
            code: code.pairing_code,
            name: "Lab A".into(),
            history: true,
            edits: true,
        })
        .await,
        Outcome::Paired(None)
    ));
    assert_eq!(a.status().space_id, pair.space_id);
    server.stop();
    let reply = execute(
        &a.db,
        "synthetic-host",
        Request {
            space: pair.space_id,
            action: Action::Scope(false, false),
        },
    )
    .await
    .unwrap();
    assert!(reply.reload && reply.sync_error.is_some());
    assert!(
        !reply.status.scope_history && !reply.status.scope_edits && reply.status.scope_sync_pending
    );
    pool.close().await;
}

// Run an actual server on its own runtime. Dropping that runtime tears down
// established HTTP and SSE connections as well as the TCP listener.
struct TestServer {
    address: SocketAddr,
    stop: tokio::sync::oneshot::Sender<()>,
    thread: std::thread::JoinHandle<()>,
}

impl TestServer {
    async fn start(app: api::AppState, addr: SocketAddr) -> Self {
        let listener = TcpListener::bind(addr).await.unwrap().into_std().unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stop_rx) = tokio::sync::oneshot::channel();
        let thread = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let http = axum::serve(
                        TcpListener::from_std(listener).unwrap(),
                        api::build_app(app).into_make_service_with_connect_info::<SocketAddr>(),
                    );
                    tokio::select! {
                        _=stop_rx=>{},
                        result=http=>result.unwrap(),
                    }
                });
        });
        Self {
            address,
            stop,
            thread,
        }
    }
    fn stop(self) {
        let _ = self.stop.send(());
        self.thread.join().unwrap();
    }
}

struct Running {
    worker: Worker,
    events: tokio::sync::mpsc::UnboundedReceiver<(bool, anyhow::Result<Reply>)>,
}
impl Running {
    fn start(path: &Path) -> Self {
        let (tx, events) = tokio::sync::mpsc::unbounded_channel();
        let worker = Worker::start(
            Database::open(path).unwrap(),
            "synthetic-host",
            || {},
            move |automatic, reply| {
                let _ = tx.send((automatic, reply));
            },
        )
        .unwrap();
        Self { worker, events }
    }
    async fn command(&mut self, space: Option<String>, action: Action) -> Outcome {
        self.worker.send(Request { space, action }).unwrap();
        while let Some((auto, result)) = self.events.recv().await {
            let r = result.unwrap();
            if !auto {
                assert_eq!(r.sync_error, None);
                return r.result.unwrap();
            }
        }
        panic!("worker exited")
    }
    async fn until(&mut self, check: impl Fn(&Reply) -> bool) {
        while let Some((auto, result)) = self.events.recv().await {
            let r = result.unwrap();
            if auto && check(&r) {
                return;
            }
        }
        panic!("worker exited")
    }
}

#[tokio::test]
async fn automatic_sync_survives_network_loss_and_process_restart() {
    tokio::time::timeout(Duration::from_secs(24), async {
        let root = tempfile::tempdir().unwrap();
        let pool = db::open_pool(root.path().join("server.db").to_str().unwrap())
            .await
            .unwrap();
        let acct = db::create_account(&pool, "auto", 8 << 20).await.unwrap();
        let state = api::AppState::new(pool.clone(), db::ensure_server_id(&pool).await.unwrap());
        let server = TestServer::start(state.clone(), "127.0.0.1:0".parse().unwrap()).await;
        let address = server.address;
        let code = db::create_pairing_code(&pool, &acct.account_id, 5)
            .await
            .unwrap();
        let a_dir = tempfile::tempdir_in(root.path()).unwrap();
        let b_dir = tempfile::tempdir_in(root.path()).unwrap();
        let a = Device::open(a_dir.path());
        let b = Device::open(b_dir.path());
        let insert = |text: &str| {
            let row = dictation_record(text.to_owned(), 700, "fixture".into());
            let id = row.id.clone();
            assert!(a.db.persist_record(row).unwrap());
            id
        };
        let private = insert("private");
        let mut first = Running::start(a_dir.path());
        first
            .command(
                None,
                Action::Pair {
                    setup: Some((format!("http://{address}"), String::new())),
                    code: code.pairing_code,
                    name: "A".into(),
                    history: true,
                    edits: true,
                },
            )
            .await;
        let space = a.status().space_id;
        let Outcome::Invite(invite) = first.command(space.clone(), Action::Invite).await else {
            panic!()
        };
        let mut second = Running::start(b_dir.path());
        second
            .command(
                None,
                Action::Pair {
                    setup: None,
                    code: invite.invite_code,
                    name: "B".into(),
                    history: true,
                    edits: true,
                },
            )
            .await;
        // No manual sync from here on. Both server subscriptions must be live.
        while !state
            .buses
            .get(&acct.account_id)
            .is_some_and(|b| b.receiver_count() == 2)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let id = insert("auto");
        first.worker.changed();
        second
            .until(|r| r.reload && b.db.history_record(&id).is_ok())
            .await;
        assert!(matches!(
            b.db.history_record(&private),
            Err(StorageError::NotFound(_))
        ));
        edits::set_final_text_with_parents(b.db.connection(), &id, "edited", None).unwrap();
        second.worker.changed();
        first
            .until(|r| {
                r.reload
                    && a.db.history_record(&id).unwrap().edited_text.as_deref() == Some("edited")
            })
            .await;
        server.stop();
        let pending = insert("offline");
        first.worker.changed();
        first
            .until(|r| r.sync_error.is_some() && r.status.pending_ops_count > 0)
            .await;
        let server = TestServer::start(state.clone(), address).await;
        second
            .until(|r| r.reload && b.db.history_record(&pending).is_ok())
            .await;
        first
            .until(|r| r.status.pending_ops_count == 0 && r.sync_error.is_none())
            .await;
        assert_eq!(a.status().pending_ops_count, 0);
        drop(first);
        drop(second);
        a.db.delete_history_record(&id).unwrap();
        assert!(a.status().pending_ops_count > 0);
        // A transient local read failure at startup must not disable auto sync.
        let credentials = a.creds.path();
        let held = a_dir.path().join("temporarily-unavailable");
        std::fs::rename(credentials, &held).unwrap();
        let mut first = Running::start(a_dir.path());
        let (automatic, failure) = first.events.recv().await.unwrap();
        assert!(automatic && failure.is_err());
        std::fs::rename(held, credentials).unwrap();
        first
            .until(|r| r.status.pending_ops_count == 0 && r.sync_error.is_none())
            .await;
        let mut second = Running::start(b_dir.path());
        second
            .until(|r| {
                r.reload && matches!(b.db.history_record(&id), Err(StorageError::NotFound(_)))
            })
            .await;
        second.command(space, Action::Disconnect).await;
        assert!(!b.status().configured);
        drop(second);
        drop(first);
        server.stop();
        pool.close().await;
    })
    .await
    .expect("timed out waiting for automatic propagation");
}
