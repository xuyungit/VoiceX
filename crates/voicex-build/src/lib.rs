//! Common build metadata for the two desktop hosts.
use std::env;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn git_output(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8(output.stdout).ok()?.trim().to_owned();
    (!value.is_empty()).then_some(value)
}

fn git_path(name: &str) -> Option<PathBuf> {
    git_output(&["rev-parse", "--git-path", name]).map(PathBuf::from)
}

fn watch_git_commit() {
    // Ask Git for paths: HEAD is per worktree, branch refs are shared.
    let Some(head) = git_path("HEAD") else { return };
    println!("cargo:rerun-if-changed={}", head.display());
    // Reftable stores HEAD and branch updates in table lists instead of ref files.
    if let Some(tables) = git_path("reftable/tables.list").filter(|path| path.is_file()) {
        println!("cargo:rerun-if-changed={}", tables.display());
        if let Some(shared) = git_output(&["rev-parse", "--git-common-dir"]) {
            let shared_tables = PathBuf::from(shared).join("reftable/tables.list");
            if shared_tables != tables && shared_tables.is_file() {
                println!("cargo:rerun-if-changed={}", shared_tables.display());
            }
        }
        return;
    }
    let Some(branch) = git_output(&["symbolic-ref", "--quiet", "HEAD"]) else {
        return; // Detached HEAD.
    };
    let Some(loose_ref) = git_path(&branch) else {
        return;
    };
    // A packed branch gets a loose ref on its next commit. Watching a
    // missing file would make Cargo rerun this script on every build.
    if let Some(existing) = loose_ref.ancestors().find(|path| path.exists()) {
        println!("cargo:rerun-if-changed={}", existing.display());
    }
    if !loose_ref.is_file() {
        if let Some(packed) = git_path("packed-refs").filter(|path| path.is_file()) {
            println!("cargo:rerun-if-changed={}", packed.display());
        }
    }
}

pub fn emit() {
    let profile = env::var("PROFILE").unwrap_or_else(|_| "unknown".to_string());
    println!("cargo:rustc-env=VOICEX_BUILD_PROFILE={}", profile);

    let build_time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs().to_string())
        .unwrap_or_else(|_| "0".to_string());
    println!("cargo:rustc-env=VOICEX_BUILD_TIME={}", build_time);

    // Isolated builds can receive an exported source tree without .git.
    println!("cargo:rerun-if-env-changed=VOICEX_SOURCE_COMMIT");
    let commit = env::var("VOICEX_SOURCE_COMMIT")
        .ok()
        .filter(|s| (7..=40).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .or_else(|| git_output(&["rev-parse", "--short", "HEAD"]))
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=VOICEX_GIT_COMMIT={}", commit);
    watch_git_commit();
}
