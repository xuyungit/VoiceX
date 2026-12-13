//! Explicit integration test with a local model and synthesized speech.
use std::{env, path::PathBuf};
use voicex_core::{
    local_asr::{Audio, Cancel, Error, Recognizer},
    storage::Database,
};

#[test]
#[ignore = "requires the Lab native runtime and synthetic speech WAV"]
fn local_speech_survives_reopen_and_cancel() {
    let engine = PathBuf::from(env::var_os("LAB_ENGINE").expect("set LAB_ENGINE"));
    let speech = PathBuf::from(env::var_os("LAB_SPEECH").expect("set LAB_SPEECH"));
    let expected = env::var("LAB_EXPECT").expect("set LAB_EXPECT");
    assert!(!expected.is_empty());
    let mut recognizer = Recognizer::load(&engine).unwrap();
    let cancelled = Cancel::default();
    cancelled.cancel();
    let read = || Audio::read_wav(&speech).unwrap();
    assert!(matches!(
        recognizer.recognize(read(), &cancelled),
        Err(Error::Cancelled)
    ));
    let mut silence = Audio::new(16000).unwrap();
    silence.append(&[0; 32000]).unwrap();
    assert!(matches!(
        recognizer.recognize(silence, &Cancel::default()),
        Err(Error::NoSpeech)
    ));
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    let device = db.get_or_create_device_id().unwrap();
    let row = recognizer.recognize(read(), &Cancel::default()).unwrap();
    assert!(row.text.contains(&expected), "missing expected phrase");
    assert!(row.duration_ms > 0 && row.audio_path.is_none());
    assert!(db.persist_record(row.clone()).unwrap());
    assert!(!db.persist_record(row.clone()).unwrap());
    db.close().unwrap();
    recognizer.unload();
    let second = recognizer.recognize(read(), &Cancel::default()).unwrap();
    assert!(second.text.contains(&expected));
    let db = Database::open(dir.path()).unwrap();
    assert!(db.get_history(10, 0).unwrap()[0].text == row.text);
    db.delete_history_record(&row.id).unwrap();
    assert!(db.get_history(10, 0).unwrap().is_empty());
    assert_eq!(
        db.get_local_usage_stats(&device)
            .unwrap()
            .total_recording_count,
        1
    );
    db.close().unwrap();
}
