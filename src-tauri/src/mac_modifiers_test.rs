use core_graphics::event::CGEventFlags as Flags;
use voicex_desktop::mac_modifiers::{ModifierSample, WaitSamples};
const SHIFT: Flags = Flags::CGEventFlagShift;
#[test]
#[ignore = "Isolated production logger and read-only Quartz snapshot"]
fn blocked_summary_reaches_the_diagnostic_log() {
    let directory = tempfile::tempdir().unwrap();
    crate::logging::init(directory.path()).unwrap();
    let path = directory.path().join(crate::logging::LOG_FILE_NAME);
    let mut samples = WaitSamples::default();
    let id = uuid::Uuid::new_v4();
    for _ in 0..300 {
        samples.observe(ModifierSample {
            flags: SHIFT,
            fn_down: false,
        });
    }
    assert!(!std::fs::read_to_string(&path)
        .unwrap()
        .contains("modifier_blocked"));
    for _ in 0..2 {
        samples.report("dispatch_wait", Some(id));
    }
    let output = std::fs::read_to_string(path).unwrap();
    assert_eq!(output.matches("event=modifier_blocked").count(), 1);
    assert!(output.contains(&format!("stage=dispatch_wait injection_id={id}")));
    assert!(output.contains("polls=300 changes=0 first_flags=0x20000"));
}
