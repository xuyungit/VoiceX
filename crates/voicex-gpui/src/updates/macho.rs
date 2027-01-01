//! VoiceX ships separate, thin 64-bit Mac binaries. Read the Mach-O header
//! directly so an update doesn't require Xcode tools or a translation runtime.
use std::{fs::File, io::Read, path::Path};

pub fn check(path: &Path, arch: &str) -> anyhow::Result<()> {
    let mut header = [0; 8];
    File::open(path)?.read_exact(&mut header)?;
    anyhow::ensure!(
        architecture(header) == Some(arch),
        "expected a {arch} Mach-O binary at {}",
        path.display()
    );
    Ok(())
}

fn architecture(header: [u8; 8]) -> Option<&'static str> {
    // MH_MAGIC_64, then CPU_TYPE_ARM64 or CPU_TYPE_X86_64 (little endian).
    match header {
        [0xcf, 0xfa, 0xed, 0xfe, 12, 0, 0, 1] => Some("aarch64"),
        [0xcf, 0xfa, 0xed, 0xfe, 7, 0, 0, 1] => Some("x86_64"),
        _ => None,
    }
}

#[test]
fn accepts_only_the_requested_mac_architecture() {
    let exe = std::env::current_exe().unwrap();
    check(&exe, std::env::consts::ARCH).unwrap();
    let other = if cfg!(target_arch = "aarch64") {
        "x86_64"
    } else {
        "aarch64"
    };
    assert!(check(&exe, other).is_err());
    assert_eq!(architecture([0; 8]), None);
}
