//! The real AVSpeech delegate needs the main run loop. Use a test process
//! with its own main thread and zero utterance volume. No system volume changes.
#[cfg(target_os = "macos")]
#[path = "../src/output/handle.rs"]
mod input_host;
#[cfg(target_os = "macos")]
#[path = "../../../src-tauri/src/tts/mac_system.rs"]
mod mac_system;
#[cfg(target_os = "macos")]
#[allow(dead_code)]
mod tts {
    include!("../../../src-tauri/src/tts/backend.rs");
}
#[cfg(target_os = "macos")]
use tts::*;

#[cfg(target_os = "macos")]
fn exercise() -> anyhow::Result<()> {
    use std::time::{Duration, Instant};
    let backend = mac_system::MacSystemBackend::new(input_host::AppHandle);
    let voices = backend.list_voices()?;
    let voice = voices
        .iter()
        .find(|v| v.language.starts_with("zh"))
        .or_else(|| voices.first())
        .ok_or_else(|| anyhow::anyhow!("No installed system voice"))?;
    let slot = SessionSlot::default();
    for cancel in [true, false] {
        let mut request = TtsRequest::plain("第一句。第二句。".into());
        request.voice = Some(voice.id.clone());
        request.volume = Some(0.0);
        request.piece_limit = Some(4);
        let expected = split_for_backend(&request.text, 4);
        assert_eq!(expected.len(), 2);
        backend.start(request, slot.claim())?;
        let mut seen = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(12);
        while slot.is_active() && Instant::now() < deadline {
            if let Some(piece) = backend.progress() {
                assert_eq!(piece.text, expected[piece.index]);
                if seen.last() != Some(&piece.index) {
                    seen.push(piece.index);
                }
                if cancel {
                    slot.release();
                    backend.stop()?;
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!slot.is_active());
        assert_eq!(seen, if cancel { vec![0] } else { vec![0, 1] });
        assert!(backend.progress().is_none());
    }
    println!("PASS muted AVSpeech, cancel, restart and both caption callbacks");
    Ok(())
}

#[cfg(target_os = "macos")]
fn main() -> anyhow::Result<()> {
    use core_foundation::runloop::{CFRunLoop, kCFRunLoopDefaultMode};
    let worker = std::thread::spawn(exercise);
    while !worker.is_finished() {
        objc2::rc::autoreleasepool(|_| {
            CFRunLoop::run_in_mode(
                unsafe { kCFRunLoopDefaultMode },
                std::time::Duration::from_millis(20),
                false,
            );
        });
    }
    worker.join().unwrap()
}
#[cfg(not(target_os = "macos"))]
fn main() {
    println!("SKIP macOS system speech");
}
