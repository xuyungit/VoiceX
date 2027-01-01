//! Watch the sources of the daily desktop build. Only the child we launched
//! receives a reload request. Never signal a process by name or bundle ID.
use super::*;
use notify::{RecursiveMode, Watcher};
use std::{
    io::Write,
    process::{Child, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    time::Duration,
};

const QUIET: Duration = Duration::from_millis(400);
const CRATES: &[&str] = &[
    "crates/voicex-build",
    "crates/voicex-core",
    "crates/voicex-desktop",
    "crates/voicex-desktop/vendor/rdev",
    "crates/voicex-gpui",
    "sync-protocol",
];

fn build_input(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    if name.starts_with('.') {
        return false;
    }
    matches!(
        name,
        "Cargo.toml" | "Cargo.lock" | "config.toml" | "THIRD_PARTY_LICENSES"
    ) || matches!(
        path.extension().and_then(|s| s.to_str()),
        Some("rs" | "rc" | "proto" | "json" | "pub" | "png" | "icns" | "ico" | "ogg")
    )
}

fn sources() -> Result<(notify::RecommendedWatcher, Receiver<()>)> {
    let (tx, rx) = mpsc::sync_channel(1);
    let mut watcher =
        notify::recommended_watcher(move |change: notify::Result<notify::Event>| match change {
            Ok(event)
                if event.need_rescan()
                    || (!event.kind.is_access() && event.paths.iter().any(|p| build_input(p))) =>
            {
                let _ = tx.try_send(());
            }
            Ok(_) => (),
            Err(e) => eprintln!("Source watch error: {e}"),
        })?;
    // Watch parent directories so editors can replace files by rename.
    // Never recurse into target, logs, test output or the rest of the repo.
    use RecursiveMode::{NonRecursive, Recursive};
    for root in [".", ".cargo", "assets"] {
        watcher.watch(Path::new(root), NonRecursive)?;
    }
    for root in CRATES {
        let dir = Path::new(root);
        watcher.watch(dir, NonRecursive)?;
        watcher.watch(&dir.join("src"), Recursive)?;
    }
    for root in [
        "assets/config",
        "crates/voicex-desktop/icons",
        "crates/voicex-desktop/proto",
    ] {
        watcher.watch(Path::new(root), Recursive)?;
    }
    Ok((watcher, rx))
}

fn launch(exe: &Path, ack: &Path, background: bool) -> Result<Child> {
    let mut cmd = Command::new(exe);
    cmd.stdin(Stdio::piped()).env("VOICEX_DEV_WATCH", ack);
    if background {
        cmd.env("VOICEX_DEV_BACKGROUND", "1");
    }
    println!("Starting {}", exe.display());
    Ok(cmd.spawn()?)
}

// Quit from the tray and a requested reload both exit normally on AppKit.
// Only the latter acknowledges the request when the app is ready to stop.
fn retire(child: &mut Child, ack: &Path) -> Result<Option<bool>> {
    if child.try_wait()?.is_some() {
        return Ok(None);
    }
    eprintln!("Build ready. Waiting for VoiceX to finish current work…");
    let mut pipe = child.stdin.take().context("missing dev control pipe")?;
    pipe.write_all(b"reload\n")?;
    drop(pipe);
    let status = child.wait()?;
    ensure!(status.success(), "VoiceX exited with {status}");
    if !ack.try_exists()? {
        return Ok(None);
    }
    let background = fs::read(ack)? == b"background";
    fs::remove_file(ack)?;
    Ok(Some(background))
}

pub(super) fn watch() -> Result<()> {
    let (_watcher, changes) = sources()?;
    let dir = tempfile::tempdir()?;
    let ack = dir.path().join("reload");
    let exe = Project::load()?.application("dev")?;
    let mut child = launch(&exe, &ack, false)?;
    let mut changed = false;
    eprintln!("Watching desktop sources. Quit VoiceX to stop.");
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "VoiceX exited with {status}");
            return Ok(());
        }
        if !changed {
            match changes.recv_timeout(QUIET) {
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => bail!("source watcher stopped"),
                Ok(()) => (),
            }
        }
        while changes.recv_timeout(QUIET).is_ok() {}
        eprintln!("Sources changed. Rebuilding VoiceX…");
        let build = Project::load().and_then(|project| {
            project.stage_application("dev", false, None, Some(&exe), Platform::HOST)
        });
        // Keep the old process through another build if a save arrived while
        // Cargo was still working. Do not restart into an intermediate edit.
        changed = changes.try_recv().is_ok();
        if changed {
            continue;
        }
        let staged = match build {
            Ok(app) => app,
            Err(e) => {
                eprintln!("Rebuild failed: {e:#}. Keeping the current app. Waiting for edits.");
                continue;
            }
        };
        let Some(background) = retire(&mut child, &ack)? else {
            return Ok(());
        };
        staged.install()?;
        child = launch(&exe, &ack, background)?;
    }
}

#[test]
fn source_filter_ignores_editor_artifacts_and_notes() {
    for file in [
        "src/main.rs",
        "Cargo.lock",
        "Cargo.toml",
        "assets/config/asr/models.json",
        "assets/updater.pub",
        "voice_locales.json",
        "speech.proto",
    ] {
        assert!(build_input(Path::new(file)), "{file}");
    }
    for file in [
        "src/.draft.rs",
        "main.rs~",
        "main.rs.swp",
        "README.md",
        "out.log",
    ] {
        assert!(!build_input(Path::new(file)), "{file}");
    }
}
