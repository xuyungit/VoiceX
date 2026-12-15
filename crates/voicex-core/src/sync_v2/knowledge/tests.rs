use super::*;

#[test]
fn replaying_a_deleted_word_before_its_parent_keeps_it_deleted() {
    let db = Connection::open_in_memory().unwrap();
    init(&db).unwrap();
    let word = Change {
        key: "term".into(),
        value: Some(Item::Word),
        parents: vec![],
    };
    let removed = Change {
        key: word.key.clone(),
        value: None,
        parents: vec!["first".into()],
    };
    for (id, change) in [("later", &removed), ("first", &word), ("later", &removed)] {
        apply(&db, "space", SyncDomain::Dictionary, id, change).unwrap();
    }
    let mut settings = AppSettings::default();
    project(&db, "space", SyncDomain::Dictionary, &mut settings).unwrap();
    assert!(settings.dictionary_text.is_empty());
    let versions = heads(&db, "space", SyncDomain::Dictionary).unwrap();
    assert_eq!(versions["term"].len(), 1);
    assert_eq!(versions["term"][0].id, "later");
}

#[test]
fn bundled_prompts_stay_local_in_both_languages() {
    for key in PROMPT_KEYS {
        for language in ["en", "zh"] {
            assert!(is_default(key, &DEFAULT_PROMPTS[key][language]));
        }
        assert!(!is_default(key, "user's own prompt"));
    }
}
