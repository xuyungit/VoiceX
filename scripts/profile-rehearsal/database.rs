pub(crate) fn close_fixture() {
    super::history_search::close_fixture_readers();
    let mut guard = DB.get().unwrap().lock().unwrap();
    assert!(guard.is_autocommit());
    let db = std::mem::replace(&mut *guard, Connection::open_in_memory().unwrap());
    db.close().unwrap();
}
