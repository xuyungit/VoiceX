pub(crate) fn fixture_reply(
    conn: &Connection,
    space: &str,
    sent: &[EnvelopeSubmission],
    reply: &PushEnvelopesResponse,
) -> Result<usize, StorageError> {
    apply_outbox_reply(conn, space, sent, reply)
}
