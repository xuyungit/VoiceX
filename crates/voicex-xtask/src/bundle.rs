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

fn stage_runtime(resources: &Path) -> Result<()> {
    let runtime = resources.join("transcribe-cpp");
    fs::create_dir_all(&runtime)?;
    copy(
        "THIRD_PARTY_LICENSES",
        &resources.join("THIRD_PARTY_LICENSES"),
    )?;
    let root = Path::new(ENGINE);
    copy(root.join(VAD), &runtime.join(VAD))?;
    let (dir, ext) = if MAC {
        ("macos-aarch64", "dylib")
    } else {
        ("windows-x86_64", "dll")
    };
    for file in fs::read_dir(root.join(dir))? {
        let file = file?;
        if file.path().extension().is_some_and(|s| s == ext) {
            let dst = runtime.join(file.file_name());
            copy(file.path(), &dst)?;
            if MAC {
                codesign(&dst)?;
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
            .filter_map(|f| {
                Some((
                    Version::parse(&f.file_name().to_string_lossy()).ok()?,
                    f.path(),
                ))
            })
            .max()
            .context("missing VC redistributables")?
            .1
    };
    let crt = fs::read_dir(redist.join("x64"))?
        .filter_map(Result::ok)
        .map(|f| f.path())
        .find(|p| p.join("msvcp140.dll").is_file())
        .context("missing x64 VC CRT")?;
    for file in [
        "msvcp140.dll",
        "vcruntime140.dll",
        "vcruntime140_1.dll",
        "msvcp140_1.dll",
        "msvcp140_2.dll",
    ] {
        if file.starts_with("msvcp140_") && !crt.join(file).exists() {
            continue;
        }
        copy(crt.join(file), &dst.join(file))?;
    }
    Ok(())
}

fn codesign(path: &Path) -> Result<()> {
    let id = env::var("LAB_SIGN_IDENTITY").unwrap_or_else(|_| "VoiceX Local Code Signing".into());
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
fn stage_qwen(cache: &Path, dst: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let models: serde_json::Value =
        serde_json::from_str(include_str!("../../../src/shared/localAsrModels.json"))?;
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
    codesign(dst)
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
<key>LSUIElement</key><true/>
<key>NSMicrophoneUsageDescription</key><string>默认在本机听写。选择云端识别后会将音频发送至所选的语音识别服务。使用全局热键可将文字输入当前应用。</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>"#
    )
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

impl Project {
    pub fn application(&self, mode: &str, official: bool, out: Option<&Path>) -> Result<PathBuf> {
        ensure!(
            cfg!(any(
                all(target_os = "macos", target_arch = "aarch64"),
                all(windows, target_arch = "x86_64")
            )),
            "requires Apple Silicon or Windows x64"
        );
        let daily = mode != "lab";
        let release = mode != "dev";
        let profile = self.target.join(if release { "release" } else { "debug" });
        let parent = out.unwrap_or(if daily { &profile } else { &self.target });
        let mut build = cargo("build", CLIENT);
        build.args(["--bin", "voicex-gpui"]);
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
        if out.is_some() {
            build.args(["--bin", "voicex-tts"]);
        }
        run(&mut build)?;
        fs::create_dir_all(parent)?;
        let tmp = tempdir_in(parent)?;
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
        let root = tmp.path().join(&folder);
        let relative = if MAC {
            format!("Contents/MacOS/{exe}")
        } else {
            format!("{exe}.exe")
        };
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
        if out.is_some() {
            let cli = if MAC { "voicex-tts" } else { "voicex-tts.exe" };
            copy(profile.join(cli), &bindir.join(cli))?;
            if MAC {
                codesign(&bindir.join(cli))?;
            }
        }
        if MAC {
            let res = root.join("Contents/Resources");
            stage_runtime(&res)?;
            copy(
                "crates/voicex-desktop/icons/icon.icns",
                &res.join("icon.icns"),
            )?;
            #[cfg(target_os = "macos")]
            stage_qwen(&self.target, &bindir.join("qwen-asr"))?;
            fs::write(
                root.join("Contents/Info.plist"),
                plist(name, id, exe, &self.version),
            )?;
            codesign(&root)?;
            verify_mac(&root)?;
        } else {
            stage_crt(&root)?;
            stage_runtime(&root)?;
        }
        let dest = parent.join(folder);
        replace_dir(&root, &dest, &relative)?;
        Ok(dest.join(relative))
    }
}
