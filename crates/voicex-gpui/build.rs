fn main() {
    voicex_build::emit();
    #[cfg(windows)]
    {
        // GPUI loads icon group 1 from the executable for its window class.
        println!("cargo:rerun-if-changed=voicex.rc");
        println!("cargo:rerun-if-changed=../voicex-desktop/icons/icon.ico");
        let version = [
            if cfg!(feature = "daily") {
                "VX_DAILY=1"
            } else {
                "VX_DAILY=0"
            },
            concat!("VX_MAJOR=", env!("CARGO_PKG_VERSION_MAJOR")),
            concat!("VX_MINOR=", env!("CARGO_PKG_VERSION_MINOR")),
            concat!("VX_PATCH=", env!("CARGO_PKG_VERSION_PATCH")),
        ];
        embed_resource::compile_for("voicex.rc", &["voicex-gpui"], version)
            .manifest_required()
            .expect("Windows application icon");
    }
}
