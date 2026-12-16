use std::{env, fs, path::PathBuf};
fn main() {
    println!("cargo:rerun-if-env-changed=PROTOC");
    let root = std::path::Path::new("proto");
    println!("cargo:rerun-if-changed={}", root.display());
    let mut config = tonic_prost_build::Config::new();
    if std::env::var_os("PROTOC").is_none() {
        config.protoc_executable(protoc_bin_vendored::protoc_bin_path().expect("vendored protoc"));
    }
    tonic_prost_build::configure()
        .build_server(false)
        .compile_with_config(
            config,
            &[
                "google/cloud/speech/v2/cloud_speech.proto",
                "google/longrunning/operations.proto",
                "google/rpc/status.proto",
            ]
            .map(|p| root.join(p)),
            &[root.to_path_buf()],
        )
        .expect("Google Speech V2 protos");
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
    println!("cargo:rerun-if-changed=../../assets/config/llm/default_prompts.json");
    let prompts: serde_json::Value =
        serde_json::from_str(include_str!("../../assets/config/llm/default_prompts.json"))
            .expect("invalid default_prompts.json");
    for key in ["ttsTranslate", "ttsPreprocess"] {
        let text = prompts[key]["zh"]
            .as_str()
            .filter(|text| !text.trim().is_empty())
            .unwrap_or_else(|| panic!("missing default prompt {key}.zh"));
        fs::write(out_dir.join(format!("{key}.zh.txt")), text).unwrap();
    }
}
