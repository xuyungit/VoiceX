fn main() {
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
