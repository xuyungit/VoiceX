pub(crate) fn close_fixture_readers() {
    let r = readers().unwrap();
    for reader in [&r.pages, &r.counts] {
        let db = std::mem::replace(
            &mut *reader.blocking_lock(),
            Connection::open_in_memory().unwrap(),
        );
        db.close().unwrap();
    }
}
