pub(crate) fn close_fixture() {
    super::history_search::close_fixture_readers();
    let mut guard = DB.get().unwrap().lock().unwrap();
    assert!(guard.is_autocommit());
    let db = std::mem::replace(&mut *guard, Connection::open_in_memory().unwrap());
    db.close().unwrap();
}

// Deliberately interleave a replacement between selection and filesystem I/O.
pub(crate) fn fixture_replace(replace: impl FnOnce()) {
    let before = Utc::now().to_rfc3339();
    let batch = with_db(|c| retention_candidates(c, None, Some(&before))).unwrap();
    assert_eq!(batch.len(), 1);
    replace();
    let ready = prune_recordings(&batch);
    with_db(|c| apply_retention_batch(c, &ready)).unwrap();
}
