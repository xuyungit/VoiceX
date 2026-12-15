//! Connect the original observer to the selected database and GPUI event loop.
use crate::{Bus, Event, post_edit::records, storage};
use std::sync::OnceLock;
use voicex_core::storage::StorageError;
use voicex_core::storage::edits::ObservedEditScope;
fn observation_scope(daily: bool) -> ObservedEditScope {
    if daily {
        ObservedEditScope::FollowSyncSettings
    } else {
        ObservedEditScope::DeviceOnly
    }
}

static BUS: OnceLock<Bus> = OnceLock::new();

pub fn init(bus: &Bus) -> Result<(), StorageError> {
    init_for(bus, crate::profile::DAILY)
}

fn init_for(bus: &Bus, daily: bool) -> Result<(), StorageError> {
    let _ = BUS.set(bus.clone());
    let _ = crate::post_edit::diagnostics::NOTIFY.set(status_changed);
    crate::post_edit::records::init(crate::post_edit::records::ObserverHost {
        scope: observation_scope(daily),
        changed,
        history_changed,
    })?;
    if let Err(err) = storage::with_db(records::cleanup) {
        log::warn!("Post-edit tombstone cleanup failed: {err}");
    }
    Ok(())
}

pub fn changed() {
    if records::save_error().is_some() {
        // Failed saves have no history update, but the edits tab shows the error.
        if let Some(bus) = BUS.get() {
            let _ = bus.try_send(Event::RefreshHistory);
        }
    }
    status_changed();
}

fn status_changed() {
    if let Some(bus) = BUS.get() {
        let _ = bus.try_send(Event::ObservationChanged);
    }
}

pub(crate) fn history_changed(_: &str) {
    if let Some(bus) = BUS.get() {
        let _ = bus.try_send(Event::RefreshHistory);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        library::{Reply, Request},
        post_edit::{
            diagnostics,
            platform::CompositionState,
            records::{Mode, Record, Source},
        },
    };
    use voicex_core::{
        storage::{Database, HistoryRecord},
        sync_v2::store,
    };

    pub(crate) fn sample_edit(id: &str) -> Record {
        let now = chrono::Utc::now().to_rfc3339();
        Record {
            id: uuid::Uuid::new_v4().to_string(),
            record_id: id.into(),
            session_id: "synthetic".into(),
            timestamp: now.clone(),
            last_observed_at: now,
            app_name: Some("Editor".into()),
            original_text: "支座返力".into(),
            edited_text: "支座反力".into(),
            complete: true,
            end_reason: "next_recording".into(),
            strategy: "bounded_polling".into(),
            range_evidence: "before_after_verified".into(),
            insertions: Some(0),
            deletions: Some(0),
            substitutions: Some(1),
            had_intermediate_changes: false,
            has_newer_unconfirmed_input: false,
            stable: true,
            composition: CompositionState::Inactive,
            source: Source::Observed,
        }
    }

    #[test]
    #[ignore = "Run separately. Installs an isolated Lab database and the process-wide observation policy."]
    fn private_observation_round_trip() {
        observation_round_trip(false);
    }

    #[test]
    #[ignore = "Run separately. Installs the daily observation policy on a temporary database."]
    fn daily_observation_round_trip() {
        observation_round_trip(true);
    }

    fn observation_round_trip(daily: bool) {
        let dir = tempfile::tempdir().unwrap();
        let (tx, _rx) = async_channel::unbounded();
        storage::attach(dir.path(), &tx).unwrap();
        init_for(&tx, daily).unwrap();
        let db = Database::open(dir.path()).unwrap();
        let c = db.connection();
        let device = db.get_or_create_device_id().unwrap();
        store::upsert_sync_space_tx(
            c,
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
        let mut row =
            HistoryRecord::translated_reading("听写".into(), "支座返力".into(), "fixture".into());
        row.mode = "assistant_push_to_talk".into();
        row.is_final = true;
        db.persist_record(row.clone()).unwrap();
        let eligible: bool = c
            .query_row(
                "SELECT sync_eligible FROM history_record WHERE id=?1",
                [&row.id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(eligible);
        let queued = || {
            c.query_row("SELECT count(*) FROM sync_outbox_ops", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
        };
        let original_queue = queued();
        assert!(original_queue > 0);
        let toggle = |on| {
            assert!(matches!(Request::Tracking(on).run(Ok(&db)),Reply::Tracking(Ok(v)) if v==on))
        };
        assert!(!diagnostics::enabled() && records::capture_ticket().is_none());
        toggle(true);
        let stale = records::capture_ticket().unwrap();
        toggle(false);
        toggle(true);
        records::load_policy().unwrap();
        assert_eq!(records::settings().mode, Mode::Records);
        let mut edit = sample_edit(&row.id);
        records::save(stale, &edit).unwrap();
        assert!(records::list(20, 0).unwrap().records.is_empty());
        let ticket = records::capture_ticket().unwrap();
        records::save(ticket, &edit).unwrap();
        let page = crate::changes::load(0, 20).unwrap();
        assert_eq!(page.rows.len(), 1);
        let history = || db.history_record(&row.id).unwrap();
        assert_eq!(history().edited_text.as_ref(), Some(&edit.edited_text));
        assert_eq!(queued(), original_queue + i64::from(daily));
        let (private,metadata):(bool,String)=c.query_row("SELECT v.is_shared=0 AND v.space_id IS NULL,p.payload FROM history_edit_versions v JOIN post_edit_record p ON v.edit_id=p.id",[],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
        assert_eq!(private, !daily);
        assert!(!metadata.contains("支座"));
        if daily {
            voicex_core::sync_v2::controls::update_scope(c, "fixture", true, false).unwrap();
            assert_eq!(queued(), original_queue);
            let second =
                voicex_core::local_asr::dictation_record("支座返力".into(), 100, "fixture".into());
            db.persist_record(second.clone()).unwrap();
            let before = queued();
            records::save(ticket, &sample_edit(&second.id)).unwrap();
            assert_eq!(
                db.history_record(&second.id)
                    .unwrap()
                    .edited_text
                    .as_deref(),
                Some("支座反力")
            );
            assert_eq!(queued(), before);
            db.delete_history_record(&second.id).unwrap();
        }
        assert!(matches!(
            Request::Edit {
                id: row.id.clone(),
                text: "手工改写".into(),
                parents: history().active_edit_id.into_iter().collect()
            }
            .run(Ok(&db)),
            Reply::Edited(_, Ok(()))
        ));
        edit.id = uuid::Uuid::new_v4().to_string();
        records::save(ticket, &edit).unwrap();
        assert_eq!(history().edited_text.as_deref(), Some("手工改写"));
        let saved = records::list(1, 0).unwrap().records.pop().unwrap();
        assert!(matches!(
            Request::DiscardEdit(saved.record.id, row.id.clone()).run(Ok(&db)),
            Reply::Discarded(Ok(()))
        ));
        records::save(ticket, &edit).unwrap();
        assert_eq!(history().edited_text, None);
        assert!(records::list(20, 0).unwrap().records.is_empty());
        db.delete_history_record(&row.id).unwrap();
        records::save(ticket, &edit).unwrap();
        assert!(db.history_record(&row.id).is_err());
        toggle(false);
    }
}
