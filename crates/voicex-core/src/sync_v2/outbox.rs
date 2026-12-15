use crate::storage::StorageError;
use rusqlite::{params, Connection};
use std::collections::HashSet;
use voicex_sync_protocol::{EnvelopeStatus, EnvelopeSubmission, PushEnvelopesResponse};

pub(super) fn record_outbox_attempt<'a>(
    conn: &Connection,
    space_id: &str,
    outcomes: impl IntoIterator<Item = (&'a str, Result<(), &'a str>)>,
) -> Result<usize, StorageError> {
    let tx = conn.unchecked_transaction()?;
    let mut confirmed = 0;
    for (op_id, outcome) in outcomes {
        match outcome {
            Ok(()) => {
                // The same reply may be replayed after a restart. Count only
                // transitions from pending to confirmed, even for duplicates.
                confirmed += tx.execute(
                    "DELETE FROM sync_outbox_ops WHERE space_id = ?1 AND op_id = ?2",
                    params![space_id, op_id],
                )?;
            }
            Err(message) => {
                tx.execute(
                    "UPDATE sync_outbox_ops SET attempt_count = attempt_count + 1, last_error = ?3
                     WHERE space_id = ?1 AND op_id = ?2",
                    params![space_id, op_id, message],
                )?;
            }
        }
    }
    tx.commit()?;
    Ok(confirmed)
}

/// Apply one server response to the exact submitted batch. Returns the
/// number of newly acknowledged operations in this space.
pub fn apply_outbox_reply(
    conn: &Connection,
    space_id: &str,
    sent: &[EnvelopeSubmission],
    response: &PushEnvelopesResponse,
) -> Result<usize, StorageError> {
    let confirmed: HashSet<_> = response
        .results
        .iter()
        .filter(|r| {
            matches!(
                r.status,
                EnvelopeStatus::Accepted | EnvelopeStatus::Duplicate
            )
        })
        .map(|r| r.op_id.as_str())
        .collect();
    let outcomes = sent.iter().map(|op| {
        let id = op.op_id.as_str();
        let status = confirmed
            .contains(id)
            .then_some(())
            .ok_or("Operation not acknowledged by sync server");
        (id, status)
    });
    record_outbox_attempt(conn, space_id, outcomes)
}
