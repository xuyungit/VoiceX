mod bundle;
mod release;
mod signing;

use anyhow::{Context, Result, bail, ensure};
use semver::Version;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

const CLIENT: &str = "crates/voicex-gpui/Cargo.toml";
const DESKTOP: &str = "crates/voicex-desktop/Cargo.toml";
const SYNC_LAB: &str = "crates/voicex-sync-lab/Cargo.toml";
const HELP: &str = "\
Run from the repository root:
  cargo xtask dev|release|lab [--build-only]
  cargo xtask check|test|integration
  cargo xtask package [--notes-file PATH]
  cargo xtask verify DIRECTORY
  cargo xtask publish vX.Y.Z --notes-file PATH [--publish]
  cargo xtask upload-windows vX.Y.Z
Package builds are local and signed with a disposable test key.
Publication requires a clean, tagged main commit. Only --publish makes a draft public.";

fn run(cmd: &mut Command) -> Result<()> {
    let status = cmd
        .status()
        .with_context(|| format!("starting {:?}", cmd.get_program()))?;
    ensure!(
        status.success(),
        "{:?} exited with {status}",
        cmd.get_program()
    );
    Ok(())
}

fn output(cmd: &mut Command) -> Result<String> {
    let out = cmd
        .output()
        .with_context(|| format!("starting {:?}", cmd.get_program()))?;
    ensure!(
        out.status.success(),
        "{:?} failed: {}",
        cmd.get_program(),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

fn cargo(op: &str, manifest: &str) -> Command {
    let mut cmd = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cmd.args([op, "--locked", "--manifest-path", manifest]);
    cmd
}

struct Project {
    version: Version,
    target: PathBuf,
}

impl Project {
    fn load() -> Result<Self> {
        let meta: serde_json::Value =
            serde_json::from_str(&output(cargo("metadata", CLIENT).args([
                "--no-deps",
                "--format-version",
                "1",
            ]))?)?;
        let package = meta["packages"]
            .as_array()
            .context("packages")?
            .iter()
            .find(|p| p["name"] == "voicex-gpui")
            .context("GPUI package")?;
        let version = Version::parse(package["version"].as_str().context("client version")?)?;
        let target = PathBuf::from(
            meta["target_directory"]
                .as_str()
                .context("target directory")?,
        );
        Ok(Self { version, target })
    }

    fn check(&self) -> Result<()> {
        // Keep opt-in tests compiling on both platforms without opening sockets or devices.
        run(cargo("check", DESKTOP).args(["--tests", "--features", "integration-tests"]))?;
        run(cargo("check", CLIENT).args([
            "--all-targets",
            "--features",
            "daily,official-updater,integration-tests",
        ]))?;
        run(cargo("check", SYNC_LAB).arg("--all-targets"))?;
        let tree = output(cargo("tree", CLIENT).args([
            "--edges",
            "normal,build",
            "--prefix",
            "none",
            "--features",
            "daily,official-updater",
        ]))?;
        for name in tree.lines().filter_map(|row| row.split_whitespace().next()) {
            ensure!(
                !matches!(name, "tauri" | "wry" | "webview2-com" | "webkit2gtk")
                    && !name.starts_with("tauri-runtime"),
                "Unexpected WebView dependency: {name}"
            );
        }
        Ok(())
    }

    fn integration(&self) -> Result<()> {
        run(cargo("test", DESKTOP).args(["--lib", "--features", "integration-tests"]))?;
        run(cargo("test", CLIENT).args([
            "--bin",
            "voicex-gpui",
            "--features",
            "integration-tests",
        ]))?;
        run(cargo("test", SYNC_LAB).args(["--test", "loopback", "--", "--test-threads=1"]))
    }

    fn test(&self) -> Result<()> {
        run(cargo("test", "crates/voicex-xtask/Cargo.toml")
            .arg("--bin")
            .arg("voicex-xtask"))?;
        run(cargo("test", "crates/voicex-core/Cargo.toml").args(["--lib", "--all-features"]))?;
        run(cargo("test", DESKTOP).arg("--lib"))?;
        run(cargo("test", CLIENT).args(["--bins", "--features", "settings-ui-tests"]))
    }
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let Some((action, opts)) = args.split_first() else {
        println!("{HELP}");
        return Ok(());
    };
    if matches!(action.as_str(), "--help" | "-h" | "help") {
        println!("{HELP}");
        return Ok(());
    }
    env::set_current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))?;
    let project = Project::load()?;
    match (action.as_str(), opts) {
        ("check", []) => project.check(),
        ("test", []) => project.test(),
        ("integration", []) => project.integration(),
        ("dev" | "release" | "lab", args) if args.is_empty() || args == ["--build-only"] => {
            let exe = project.application(action, false, None)?;
            println!("{}", exe.display());
            if args.is_empty() {
                run(&mut Command::new(exe))?;
            }
            Ok(())
        }
        ("package", []) => project.package(None, "").map(|_| ()),
        ("package", [flag, path]) if flag == "--notes-file" => project
            .package(None, &fs::read_to_string(path)?)
            .map(|_| ()),
        ("verify", [dir]) => signing::verify_directory(Path::new(dir), &project.version, false),
        ("publish", [tag, flag, path, rest @ ..])
            if flag == "--notes-file" && (rest.is_empty() || rest == ["--publish"]) =>
        {
            project.publish(tag, Some(path), !rest.is_empty())
        }
        ("upload-windows", [tag]) => project.publish(tag, None, false),
        _ => bail!("{HELP}"),
    }
}
