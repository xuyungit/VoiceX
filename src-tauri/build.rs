use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn configure_protoc() {
    println!("cargo:rerun-if-env-changed=PROTOC");
    if env::var_os("PROTOC").is_some() {
        return;
    }

    let protoc_path =
        protoc_bin_vendored::protoc_bin_path().expect("Failed to locate vendored protoc");
    env::set_var("PROTOC", protoc_path);
}

fn run_tauri_build() {
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os == "windows" && target_env == "msvc" {
        // `tauri_build`'s default winres manifest only attaches to `[[bin]]` targets,
        // leaving `cargo test --lib` without Common Controls v6 (`TaskDialogIndirect`
        // fails at startup with 0xc0000139). Let the MSVC linker embed it for all
        // linked targets (bins and test harnesses) instead of duplicating the resource.
        let attrs = tauri_build::Attributes::new().windows_attributes(
            tauri_build::WindowsAttributes::new_without_app_manifest(),
        );
        tauri_build::try_build(attrs).expect("Failed to run tauri-build");
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg=/MANIFESTDEPENDENCY:type='win32' name='Microsoft.Windows.Common-Controls' version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'"
        );
    } else {
        tauri_build::build();
    }
}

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

fn main() {
    run_tauri_build();

    configure_protoc();

    let profile = env::var("PROFILE").unwrap_or_else(|_| "unknown".to_string());
    println!("cargo:rustc-env=VOICEX_BUILD_PROFILE={}", profile);

    let build_time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs().to_string())
        .unwrap_or_else(|_| "0".to_string());
    println!("cargo:rustc-env=VOICEX_BUILD_TIME={}", build_time);

    let commit = git_output(&["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=VOICEX_GIT_COMMIT={}", commit);
    watch_git_commit();

    // Compile Google Cloud Speech-to-Text V2 proto files
    tonic_prost_build::configure()
        .build_server(false)
        .compile_protos(
            &[
                "proto/google/cloud/speech/v2/cloud_speech.proto",
                "proto/google/longrunning/operations.proto",
                "proto/google/rpc/status.proto",
            ],
            &["proto"],
        )
        .expect("Failed to compile Google Speech V2 protos");

    // Strip doc comments from generated proto files to prevent doctest failures.
    // Generated proto comments contain code snippets (e.g. RPC definitions) that
    // are not valid Rust and fail as doctests.
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    for name in &[
        "google.longrunning.rs",
        "google.rpc.rs",
        "google.cloud.speech.v2.rs",
    ] {
        let path = out_dir.join(name);
        if path.exists() {
            let content = fs::read_to_string(&path).unwrap();
            let stripped: String = content
                .lines()
                .filter(|line| !line.trim_start().starts_with("///"))
                .collect::<Vec<_>>()
                .join("\n");
            fs::write(&path, stripped).unwrap();
        }
    }

    // Preserve the Rust &str constants without parsing JSON on settings reads.
    println!("cargo:rerun-if-changed=../src/shared/defaultPrompts.json");
    let prompts: serde_json::Value =
        serde_json::from_str(include_str!("../src/shared/defaultPrompts.json"))
            .expect("invalid defaultPrompts.json");
    for key in ["assistant", "translation", "ttsTranslate", "ttsPreprocess"] {
        let text = prompts[key]["zh"]
            .as_str()
            .filter(|text| !text.trim().is_empty())
            .unwrap_or_else(|| panic!("missing default prompt {key}.zh"));
        fs::write(out_dir.join(format!("{key}.zh.txt")), text).unwrap();
    }

    println!("cargo:rerun-if-changed=icons/");
    println!("cargo:rerun-if-changed=proto/");
}
