use super::*;
#[cfg(target_os = "macos")]
use sha2::{Digest, Sha256};
use tempfile::tempdir_in;

const ENGINE: &str = "crates/voicex-desktop/vendor/transcribe-cpp";
const VAD: &str = "silero-vad-v6.2-F32.gguf";
const MAC: bool = cfg!(target_os = "macos");

fn copy(src: impl AsRef<Path>, dst: &Path) -> Result<()> {
    fs::copy(src.as_ref(), dst)
        .with_context(|| format!("copy {} to {}", src.as_ref().display(), dst.display()))?;
    Ok(())
}

fn stage_runtime(resources: &Path, official: bool, platform: Platform) -> Result<()> {
    let runtime = resources.join("transcribe-cpp");
    fs::create_dir_all(&runtime)?;
    copy(
        "THIRD_PARTY_LICENSES",
        &resources.join("THIRD_PARTY_LICENSES"),
    )?;
    let root = Path::new(ENGINE);
    copy(root.join(VAD), &runtime.join(VAD))?;
    let dir = format!("{}-{}", env::consts::OS, platform.arch());
    let ext = env::consts::DLL_EXTENSION;
    for file in fs::read_dir(root.join(dir))? {
        let file = file?;
        if file.path().extension().is_some_and(|s| s == ext) {
            let dst = runtime.join(file.file_name());
            copy(file.path(), &dst)?;
            if MAC {
                codesign(&dst, official)?;
            }
        }
    }
    ensure!(
        runtime
            .join(if MAC {
                "libtranscribe.dylib"
            } else {
                "transcribe.dll"
            })
            .is_file(),
        "missing transcribe.cpp runtime"
    );
    Ok(())
}

fn redist_version(name: &str) -> Option<[u32; 4]> {
    let mut parts = name.split('.');
    let version = [
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next().unwrap_or("0").parse().ok()?,
    ];
    parts.next().is_none().then_some(version)
}

fn stage_crt(dst: &Path) -> Result<()> {
    let redist = if let Some(dir) = env::var_os("VCToolsRedistDir") {
        PathBuf::from(dir)
    } else {
        let vswhere = PathBuf::from(env::var("ProgramFiles(x86)")?)
            .join(r"Microsoft Visual Studio\Installer\vswhere.exe");
        let vs = output(Command::new(vswhere).args([
            "-latest",
            "-products",
            "*",
            "-requires",
            "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
            "-property",
            "installationPath",
            "-utf8",
        ]))?;
        ensure!(!vs.is_empty(), "MSVC Build Tools not found");
        fs::read_dir(Path::new(&vs).join("VC/Redist/MSVC"))?
            .filter_map(Result::ok)
            .filter_map(|f| Some((redist_version(&f.file_name().to_string_lossy())?, f.path())))
            .max()
            .context("missing VC redistributables")?
            .1
    };
    const REQUIRED: [&str; 3] = ["msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll"];
    let crt = fs::read_dir(redist.join("x64"))?
        .filter_map(Result::ok)
        .map(|f| f.path())
        .find(|p| REQUIRED.iter().all(|file| p.join(file).is_file()))
        .context("missing x64 VC CRT")?;
    for file in REQUIRED.into_iter().chain(
        ["msvcp140_1.dll", "msvcp140_2.dll"]
            .into_iter()
            .filter(|f| crt.join(f).is_file()),
    ) {
        copy(crt.join(file), &dst.join(file))?;
    }
    Ok(())
}

fn codesign(path: &Path, official: bool) -> Result<()> {
    let id = (!official)
        .then(|| env::var("LAB_SIGN_IDENTITY").ok())
        .flatten()
        .filter(|id| !id.trim().is_empty())
        .unwrap_or_else(|| "VoiceX Local Code Signing".into());
    run(Command::new("codesign")
        .args(["--force", "--sign", &id, "--timestamp=none"])
        .arg(path))
}
pub fn verify_mac(app: &Path) -> Result<()> {
    run(Command::new("codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(app))
}

#[cfg(target_os = "macos")]
fn sha256(file: &Path) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(fs::read(file)?)))
}

#[cfg(target_os = "macos")]
fn stage_qwen(cache: &Path, dst: &Path, official: bool) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let models: serde_json::Value =
        serde_json::from_str(include_str!("../../../assets/config/asr/qwen_local.json"))?;
    let engine = &models["engine"];
    let exe = cache.join("qwen-asr");
    if !exe.exists() || sha256(&exe)? != engine["executableSha256"] {
        let temp = tempdir_in(cache)?;
        let archive = temp.path().join("engine.tar.gz");
        run(Command::new("curl")
            .args([
                "--disable",
                "-fL",
                "--proto",
                "=https",
                "--retry",
                "2",
                "-o",
            ])
            .arg(&archive)
            .arg(engine["archiveUrl"].as_str().context("engine URL")?))?;
        ensure!(
            sha256(&archive)? == engine["archiveSha256"],
            "invalid engine archive digest"
        );
        run(Command::new("tar")
            .arg("-xzf")
            .arg(&archive)
            .arg("-C")
            .arg(temp.path())
            .arg("qwen-asr"))?;
        let bin = temp.path().join("qwen-asr");
        ensure!(
            sha256(&bin)? == engine["executableSha256"],
            "invalid qwen-asr digest"
        );
        fs::rename(bin, &exe)?;
    }
    copy(exe, dst)?;
    fs::set_permissions(dst, fs::Permissions::from_mode(0o755))?;
    codesign(dst, official)
}

fn plist(name: &str, id: &str, exe: &str, v: &Version) -> String {
    let build = v.major * 10000 + v.minor * 100 + v.patch;
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>{id}</string>
<key>CFBundleName</key><string>{name}</string>
<key>CFBundleExecutable</key><string>{exe}</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleIconFile</key><string>icon.icns</string>
<key>CFBundleVersion</key><string>{build}</string>
<key>CFBundleShortVersionString</key><string>{v}</string>
<key>LSMinimumSystemVersion</key><string>11.0</string>
<key>NSInputMonitoringUsageDescription</key><string>VoiceX 需要监听全局热键来启动和停止录音。</string>
<key>NSAppleEventsUsageDescription</key><string>VoiceX 需要辅助功能权限以模拟键盘输入和粘贴文本。</string>
<key>LSUIElement</key><true/>
<key>NSMicrophoneUsageDescription</key><string>默认在本机听写。选择云端识别后会将音频发送至所选的语音识别服务。使用全局热键可将文字输入当前应用。</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>"#
    )
}

// macOS allows a running bundle to be moved and deleted, which can leave
// its process receiving silent microphone input after a rebuild.
#[cfg(target_os = "macos")]
fn ensure_app_idle(exe: &Path) -> Result<()> {
    if !exe.try_exists()? {
        return Ok(());
    }
    // Match the actual executable, not another build with the same bundle ID.
    let check = Command::new("/usr/sbin/lsof")
        .args(["-w", "-nP", "-a", "-d", "txt", "-Fp", "--"])
        .arg(exe)
        .output()
        .context("checking whether the previous app is running")?;
    ensure!(
        check.stdout.is_empty(),
        "{} is running. Quit it before rebuilding this app.",
        exe.display()
    );
    // lsof returns 1 with no output for a path with no open references.
    ensure!(
        check.status.code() == Some(1) && check.stderr.is_empty(),
        "cannot check {}: {} {}",
        exe.display(),
        check.status,
        String::from_utf8_lossy(&check.stderr)
    );
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn only_the_running_executable_blocks_bundle_replacement() {
    let current = env::current_exe().unwrap();
    assert!(
        ensure_app_idle(&current)
            .unwrap_err()
            .to_string()
            .contains("is running")
    );
    let dir = tempfile::tempdir().unwrap();
    let other = dir.path().join(current.file_name().unwrap());
    ensure_app_idle(&other).unwrap();
    fs::write(&other, b"inactive").unwrap();
    ensure_app_idle(&other).unwrap();
}

// Swap only generated outputs, after validating the new build.
pub fn replace_dir(new: &Path, dest: &Path, marker: &str) -> Result<()> {
    ensure!(
        !dest.is_symlink() && (!dest.exists() || dest.join(marker).is_file()),
        "unexpected output {}",
        dest.display()
    );
    let backup = new.with_file_name("previous");
    if dest.exists() {
        fs::rename(dest, &backup).context("close the previous build and retry")?;
    }
    if let Err(e) = fs::rename(new, dest) {
        if backup.exists() {
            fs::rename(&backup, dest)?;
        }
        return Err(e.into());
    }
    Ok(())
}

// A rebuild can run and be validated while the old child still owns the
// installed bundle. Dropping an obsolete build also removes its staging dir.
pub(super) struct StagedApp {
    _temp: tempfile::TempDir,
    root: PathBuf,
    dest: PathBuf,
    relative: String,
}

impl StagedApp {
    pub(super) fn install(self) -> Result<PathBuf> {
        let exe = self.dest.join(&self.relative);
        #[cfg(target_os = "macos")]
        ensure_app_idle(&exe)?;
        replace_dir(&self.root, &self.dest, &self.relative)?;
        Ok(exe)
    }
}

// Keep cross-compiled dependencies and host build scripts out of the
// native release cache. No Intel tools or executables run on Apple Silicon.
fn intel_build(build: &mut Command, target: &Path) -> Result<PathBuf> {
    const TRIPLE: &str = "x86_64-apple-darwin";
    let dir = target.join("mac-intel");
    build.args(["--target", TRIPLE, "--target-dir"]).arg(&dir);
    let rustc = env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let sysroot = |compiler: &std::ffi::OsStr| -> Result<PathBuf> {
        Ok(output(Command::new(compiler).args(["--print", "sysroot"]))?.into())
    };
    let std_dir = Path::new("lib/rustlib").join(TRIPLE).join("lib");
    let mut root = sysroot(&rustc)?;
    if !root.join(&std_dir).is_dir() {
        // Homebrew Rust ships only the host standard library. Use a matching
        // rustup compiler for this child only; never change the user's default.
        let info = output(Command::new(&rustc).arg("--version"))?;
        let version = info.split_whitespace().nth(1).context("Rust version")?;
        let hint = format!(
            "Install the Intel target: rustup toolchain install {version} --profile minimal --target {TRIPLE}"
        );
        let compiler =
            output(Command::new("rustup").args(["which", "--toolchain", version, "rustc"]))
                .context(hint.clone())?;
        root = sysroot(compiler.as_ref())?;
        ensure!(root.join(&std_dir).is_dir(), "{hint}");
        eprintln!("Building Intel with {compiler}");
        build.env("RUSTC", compiler);
    }
    // rust-objcopy resolves libLLVM from the compiler's own sysroot.
    let mut libs = vec![root.join("lib")];
    if let Some(paths) = env::var_os("DYLD_FALLBACK_LIBRARY_PATH") {
        libs.extend(env::split_paths(&paths));
    }
    build.env("DYLD_FALLBACK_LIBRARY_PATH", env::join_paths(libs)?);
    Ok(dir.join(TRIPLE))
}

impl Project {
    pub fn application(&self, mode: &str) -> Result<PathBuf> {
        self.stage_application(mode, false, None, None, Platform::HOST)?
            .install()
    }

    pub(super) fn stage_application(
        &self,
        mode: &str,
        official: bool,
        out: Option<&Path>,
        running: Option<&Path>,
        platform: Platform,
    ) -> Result<StagedApp> {
        ensure!(
            MAC || cfg!(all(windows, target_arch = "x86_64")),
            "requires macOS or Windows x64"
        );
        let daily = mode != "lab";
        let release = mode != "dev";
        let mut build = cargo("build");
        let output = if platform != Platform::HOST {
            intel_build(&mut build, &self.target)?
        } else {
            self.target.clone()
        };
        let profile = output.join(if release { "release" } else { "debug" });
        let parent = out.unwrap_or(if daily { &profile } else { &self.target });
        build.args(["-p", "voicex-gpui", "--bin", "voicex-gpui"]);
        if daily {
            build.args([
                "--features",
                if official {
                    "daily,official-updater"
                } else {
                    "daily"
                },
            ]);
        }
        if release {
            build.arg("--release");
        }
        // Spend the extra link time only on binaries distributed to users.
        if out.is_some() {
            build.env("CARGO_PROFILE_RELEASE_LTO", "fat");
        }
        let (name, id, exe) = if daily {
            ("VoiceX", "com.voicex.app", "VoiceX")
        } else {
            ("VoiceX Lab", "com.voicex.gpui-lab", "voicex-gpui")
        };
        let folder = if MAC {
            format!("{name}.app")
        } else {
            name.to_owned()
        };
        let relative = if MAC {
            format!("Contents/MacOS/{exe}")
        } else {
            format!("{exe}.exe")
        };
        let dest = parent.join(&folder);
        if let Some(running) = running {
            ensure!(
                running == dest.join(&relative),
                "Output changed. Restart cargo xtask dev."
            );
        } else {
            #[cfg(target_os = "macos")]
            ensure_app_idle(&dest.join(&relative))?;
        }
        run(&mut build)?;
        fs::create_dir_all(parent)?;
        let tmp = tempdir_in(parent)?;
        let root = tmp.path().join(&folder);
        let bin = root.join(&relative);
        let bindir = bin.parent().unwrap();
        fs::create_dir_all(bindir)?;
        copy(
            profile.join(if MAC {
                "voicex-gpui"
            } else {
                "voicex-gpui.exe"
            }),
            &bin,
        )?;
        if MAC {
            let res = root.join("Contents/Resources");
            stage_runtime(&res, official, platform)?;
            copy(
                "crates/voicex-desktop/icons/icon.icns",
                &res.join("icon.icns"),
            )?;
            #[cfg(target_os = "macos")]
            if platform == Platform::MacArm {
                stage_qwen(&self.target, &bindir.join("qwen-asr"), official)?;
            }
            fs::write(
                root.join("Contents/Info.plist"),
                plist(name, id, exe, &self.version),
            )?;
            codesign(&root, official)?;
            verify_mac(&root)?;
        } else {
            stage_crt(&root)?;
            stage_runtime(&root, official, platform)?;
        }
        Ok(StagedApp {
            _temp: tmp,
            root,
            dest,
            relative,
        })
    }
}

#[test]
fn superseded_rebuild_preserves_the_running_bundle_and_leaves_no_copies() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("app");
    let stage = |contents| {
        let tmp = tempdir_in(dir.path()).unwrap();
        let root = tmp.path().join("app");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("exe"), contents).unwrap();
        StagedApp {
            _temp: tmp,
            root,
            dest: dest.clone(),
            relative: "exe".into(),
        }
    };
    let exe = stage("old").install().unwrap();
    let next = stage("intermediate");
    assert_eq!(fs::read_to_string(&exe).unwrap(), "old");
    drop(next);
    assert_eq!(fs::read_to_string(&exe).unwrap(), "old");
    assert_eq!(stage("latest").install().unwrap(), exe);
    assert_eq!(fs::read_to_string(exe).unwrap(), "latest");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn redist_versions_sort_numerically() {
    assert!(redist_version("14.40.12345.10") > redist_version("14.40.12345.9"));
    assert_eq!(redist_version("14.40.12345"), Some([14, 40, 12345, 0]));
    assert_eq!(redist_version("14.40.12345.preview"), None);
}
