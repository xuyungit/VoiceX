use super::*;
use serde_json::Value;
use tempfile::tempdir_in;

#[cfg(target_os = "macos")]
#[path = "../../voicex-gpui/src/updates/macho.rs"]
mod macho;

#[path = "../../voicex-gpui/src/updates/notes/sections.rs"]
mod sections;

fn check_release_notes(notes: &str) -> Result<()> {
    let source = notes.trim().replace("\r\n", "\n");
    let (zh, en) = sections::bilingual(&source)
        .context("release notes need nonempty ## 中文 and ## English sections")?;
    ensure!(
        sections::has_chinese(&zh)
            && !sections::has_chinese(&en)
            && en.bytes().any(|b| b.is_ascii_alphabetic()),
        "check the Chinese and English release notes for About"
    );
    Ok(())
}

#[test]
fn release_notes_require_both_about_languages() {
    assert!(check_release_notes("## 中文\n- 更新\n## English\n- Updated").is_ok());
    for bad in [
        "只有中文",
        "## 中文\n更新\n## English\n",
        "## 中文\n更新\n## English\n更新",
    ] {
        assert!(check_release_notes(bad).is_err());
    }
}

fn check_payload(bin: &Path, platform: Platform) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        macho::check(bin, platform.arch())?;
        let runtime = bin.parent().unwrap().join("../Resources/transcribe-cpp");
        for file in fs::read_dir(&runtime)? {
            let path = file?.path();
            if path.extension().is_some_and(|s| s == "dylib") {
                macho::check(&path, platform.arch())?;
                run(Command::new("codesign")
                    .args(["--verify", "--strict"])
                    .arg(path))?;
            }
        }
        if platform == Platform::MacIntel {
            for library in [
                "libggml.dylib",
                "libggml-base.dylib",
                "libggml-cpu.dylib",
                "libtranscribe.dylib",
            ] {
                ensure!(
                    runtime.join(library).is_file(),
                    "missing Intel runtime {library}"
                );
            }
            ensure!(
                !bin.with_file_name("qwen-asr").exists(),
                "unexpected Intel qwen-asr"
            );
        } else {
            macho::check(&bin.with_file_name("qwen-asr"), platform.arch())?;
        }
    }
    if platform != Platform::HOST {
        eprintln!("Intel cross-build: static checks only. Run VoiceX --check-package on Intel.");
        return Ok(());
    }
    run(Command::new(bin).arg("--check-package"))
}

fn macos(
    root: &Path,
    dir: &Path,
    file: &Path,
    version: &Version,
    platform: Platform,
) -> Result<()> {
    #[cfg(unix)]
    std::os::unix::fs::symlink("/Applications", root.join("Applications"))?;
    let dmg = dir.join(platform.dmg(version));
    run(Command::new("hdiutil")
        .args([
            "create",
            "-quiet",
            "-volname",
            "VoiceX",
            "-format",
            "ULMO",
            "-srcfolder",
        ])
        .arg(root)
        .arg(&dmg))?;
    run(Command::new("hdiutil").args(["verify", "-quiet"]).arg(&dmg))?;
    run(Command::new("tar")
        .env("COPYFILE_DISABLE", "1")
        .args(["--no-xattrs", "-czf"])
        .arg(file)
        .arg("-C")
        .arg(root)
        .arg("VoiceX.app"))?;
    let extracted = tempfile::tempdir()?;
    run(Command::new("tar")
        .arg("-xzf")
        .arg(file)
        .arg("-C")
        .arg(extracted.path()))?;
    let app = extracted.path().join("VoiceX.app");
    bundle::verify_mac(&app)?;
    check_payload(&app.join("Contents/MacOS/VoiceX"), platform)
}

fn uninstall_files(payload: &Path, dir: &Path) -> Result<String> {
    let mut script = String::new();
    for item in fs::read_dir(dir)? {
        let item = item?;
        let path = item.path();
        let relative = path
            .strip_prefix(payload)?
            .display()
            .to_string()
            .replace('/', "\\");
        ensure!(
            !relative.contains(['$', '"', '\n', '\r']),
            "invalid payload path"
        );
        if item.file_type()?.is_dir() {
            script.push_str(&uninstall_files(payload, &path)?);
            script.push_str(&format!("RMDir \"$INSTDIR\\{relative}\"\nClearErrors\n"));
        } else {
            ensure!(item.file_type()?.is_file(), "unexpected payload entry");
            script.push_str(&format!(
                "Delete \"$INSTDIR\\{relative}\"\n!insertmacro CheckErrors\n"
            ));
        }
    }
    Ok(script)
}

#[test]
fn uninstall_manifest_deletes_nested_files_before_their_directories() {
    let root = tempfile::tempdir().unwrap();
    let nested = root.path().join("models").join("data");
    fs::create_dir_all(&nested).unwrap();
    fs::write(nested.join("engine.dll"), b"fixture").unwrap();
    let script = uninstall_files(root.path(), root.path()).unwrap();
    assert!(script.starts_with(r#"Delete "$INSTDIR\models\data\engine.dll""#));
    assert!(script.contains(r#"RMDir "$INSTDIR\models\data""#));
    assert!(!script.contains("/r "));
}

fn windows(root: &Path, file: &Path, version: &Version) -> Result<()> {
    let payload = root.join("VoiceX");
    let files = root.join("files.nsh");
    fs::write(&files, uninstall_files(&payload, &payload)?)?;
    let makensis = env::var_os("MAKENSIS").unwrap_or_else(|| "makensis.exe".into());
    let icon = env::current_dir()?.join("crates/voicex-desktop/icons/icon.ico");
    run(Command::new(makensis)
        .arg("/V2")
        .args(["/INPUTCHARSET", "UTF8"])
        .arg(format!(
            "/DPRODUCT_VERSION={}.{}.{}.0",
            version.major, version.minor, version.patch
        ))
        .arg(format!("/DVERSION={version}"))
        .arg(format!("/DOUTPUT={}", file.display()))
        .arg(format!("/DPAYLOAD={}", payload.display()))
        .arg(format!("/DICON={}", icon.display()))
        .arg(format!("/DFILES={}", files.display()))
        .arg("crates/voicex-xtask/installer.nsi"))?;
    // Windows can briefly lock the parent of a just-exited executable.
    // Run the check outside the artifact directory we rename after signing.
    let probe = root.join("verify-setup.exe");
    fs::copy(file, &probe)?;
    run(Command::new(probe).arg("/VERIFYONLY"))
}

// The Mac draft owns the notes, date and both Mac architectures. A Windows
// upload (including a retry) may only replace its own pair of entries.
fn add_windows(manifest: &mut Value, windows: &Value) -> Result<()> {
    let platforms = manifest["platforms"].as_object_mut().context("platforms")?;
    for key in Platform::Windows.keys() {
        platforms.insert(
            key.into(),
            windows["platforms"].get(key).context(key)?.clone(),
        );
    }
    Ok(())
}

#[test]
fn windows_upload_keeps_both_mac_packages_and_release_notes() {
    let mut draft = serde_json::json!({"notes":"original","platforms":{
        "darwin-aarch64":"arm","darwin-aarch64-app":"arm",
        "darwin-x86_64":"intel","darwin-x86_64-app":"intel"
    }});
    let windows = serde_json::json!({"notes":"","platforms":{
        "windows-x86_64":"win","windows-x86_64-nsis":"win"
    }});
    for _ in 0..2 {
        add_windows(&mut draft, &windows).unwrap();
    }
    assert_eq!(draft["notes"], "original");
    for (platform, value) in [
        (Platform::MacArm, "arm"),
        (Platform::MacIntel, "intel"),
        (Platform::Windows, "win"),
    ] {
        for key in platform.keys() {
            assert_eq!(draft["platforms"][key], value);
        }
    }
}

impl Project {
    pub fn package(&self, tag: Option<&str>, notes: &str, targets: &[Platform]) -> Result<PathBuf> {
        let official = tag.is_some();
        let parent = self.target.join("package");
        fs::create_dir_all(&parent)?;
        let tmp = tempdir_in(&parent)?;
        let dir = tmp.path().join("artifacts");
        fs::create_dir(&dir)?;
        for &platform in targets {
            let root = tmp.path().join(platform.arch());
            let bin = self
                .stage_application("release", official, Some(&root), None, platform)?
                .install()?;
            check_payload(&bin, platform)?;
            let file = dir.join(platform.filename(&self.version));
            if platform == Platform::Windows {
                windows(&root, &file, &self.version)?;
            } else {
                macos(&root, &dir, &file, &self.version, platform)?;
            }
        }
        signing::sign(&dir, &self.version, official, notes, targets)?;
        let test = if targets.len() > 1 {
            "test-macos"
        } else {
            "test"
        };
        let out = parent.join(tag.unwrap_or(test));
        bundle::replace_dir(&dir, &out, "latest.json")?;
        println!("{}", out.display());
        Ok(out)
    }

    fn check_tag(&self, tag: &str) -> Result<()> {
        ensure!(
            tag == format!("v{}", self.version)
                && self.version.pre.is_empty()
                && self.version.build.is_empty(),
            "expected stable tag v{}",
            self.version
        );
        let head = output(Command::new("git").args(["rev-parse", "HEAD"]))?;
        ensure!(
            output(Command::new("git").args(["status", "--porcelain", "-uno"]))?.is_empty(),
            "tracked changes"
        );
        let remote = format!("refs/tags/{tag}");
        run(Command::new("git").args([
            "fetch",
            "--no-tags",
            "origin",
            "refs/heads/main:refs/remotes/origin/main",
            &format!("{remote}:{remote}"),
        ]))?;
        ensure!(
            output(Command::new("git").args(["rev-parse", &format!("{remote}^{{commit}}")]))?
                == head,
            "HEAD does not match tag"
        );
        run(Command::new("git").args(["merge-base", "--is-ancestor", "HEAD", "origin/main"]))
    }

    pub fn publish(
        &self,
        tag: &str,
        notes_file: Option<&str>,
        publish: bool,
        targets: &[Platform],
    ) -> Result<()> {
        ensure!(
            if notes_file.is_some() {
                cfg!(target_os = "macos") && Platform::HOST == Platform::MacArm
            } else {
                cfg!(windows)
            },
            "publish on Apple Silicon, upload-windows on Windows"
        );
        self.check_tag(tag)?;
        let notes = notes_file
            .map(fs::read_to_string)
            .transpose()?
            .unwrap_or_default();
        if notes_file.is_some() {
            check_release_notes(&notes)?;
        }
        let dir = self.package(Some(tag), &notes, targets)?;
        let manifest = dir.join("latest.json");
        let gh = |op: &str| {
            let mut cmd = Command::new("gh");
            cmd.args(["release", op, tag, "--repo", signing::REPO]);
            cmd
        };
        self.check_tag(tag)?;
        let mut upload = gh("upload");
        for &platform in targets {
            let filename = platform.filename(&self.version);
            upload
                .arg(dir.join(&filename))
                .arg(dir.join(format!("{filename}.sig")));
            if platform != Platform::Windows {
                upload.arg(dir.join(platform.dmg(&self.version)));
            }
        }
        if let Some(path) = notes_file {
            let existing = gh("view").args(["--json", "isDraft,assets"]).output()?;
            if existing.status.success() {
                let draft: Value = serde_json::from_slice(&existing.stdout)?;
                ensure!(draft["isDraft"] == true, "release already published");
                ensure!(
                    targets.contains(&Platform::MacIntel)
                        || !draft["assets"]
                            .as_array()
                            .context("draft assets")?
                            .iter()
                            .any(|asset| asset["name"]
                                .as_str()
                                .is_some_and(|name| name.contains("_x86_64."))),
                    "draft already contains Intel assets; remove them before using --skip-intel"
                );
                run(gh("edit").args(["--notes-file", path]))?;
            } else {
                run(gh("create").args([
                    "--verify-tag",
                    "--draft",
                    "--title",
                    tag,
                    "--notes-file",
                    path,
                ]))?;
            }
        } else {
            let temp = tempfile::tempdir()?;
            let mac = Platform::MacArm.filename(&self.version);
            run(gh("download")
                .args([
                    "--pattern",
                    "latest.json",
                    "--pattern",
                    &mac,
                    "--pattern",
                    &format!("{mac}.sig"),
                    "--dir",
                ])
                .arg(temp.path()))?;
            let mut original: Value =
                serde_json::from_slice(&fs::read(temp.path().join("latest.json"))?)?;
            let new: Value = serde_json::from_slice(&fs::read(&manifest)?)?;
            signing::verify_artifact(
                temp.path(),
                &original,
                &self.version,
                true,
                Platform::MacArm,
            )?;
            add_windows(&mut original, &new)?;
            fs::write(&manifest, serde_json::to_vec_pretty(&original)?)?;
            signing::verify_directory(&dir, &self.version, true)?;
        }
        upload.arg("--clobber");
        run(&mut upload)?;
        run(gh("upload").arg(&manifest).arg("--clobber"))?;
        if publish {
            run(gh("edit").args(["--draft=false", "--latest"]))?;
        }
        Ok(())
    }
}
