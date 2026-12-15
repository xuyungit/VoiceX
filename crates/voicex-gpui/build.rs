#[path = "../../src-tauri/build_info.rs"]
mod build_info;

fn main() {
    build_info::emit();
    #[cfg(windows)]
    {
        // GPUI loads icon group 1 from the executable for its window class.
        println!("cargo:rerun-if-changed=voicex.rc");
        println!("cargo:rerun-if-changed=../../src-tauri/icons/icon.ico");
        let version = [
            concat!("VX_MAJOR=", env!("CARGO_PKG_VERSION_MAJOR")),
            concat!("VX_MINOR=", env!("CARGO_PKG_VERSION_MINOR")),
            concat!("VX_PATCH=", env!("CARGO_PKG_VERSION_PATCH")),
        ];
        embed_resource::compile_for("voicex.rc", &["voicex-gpui"], version)
            .manifest_required()
            .expect("Windows application icon");
    }
    let root = std::path::Path::new("../../src-tauri/proto");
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
}
