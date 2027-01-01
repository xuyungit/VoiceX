mod bundle;
mod clean;
mod dev;
mod platform;
mod release;
mod signing;

use anyhow::{Context, Result, bail, ensure};
use platform::Platform;
use semver::Version;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

const HELP: &str = "\
Run from the repository root:
  cargo xtask dev [--no-watch | --build-only]
  cargo xtask release|lab [--build-only]
  cargo xtask check|test|integration
  cargo xtask clean [--dry-run] [--profile dev | --release] [--verbose]
  cargo xtask package [--with-intel] [--notes-file PATH]
  cargo xtask verify DIRECTORY [--official]
  cargo xtask publish vX.Y.Z --notes-file PATH [--skip-intel] [--publish]
  cargo xtask upload-windows vX.Y.Z
Dev watches desktop sources and restarts after VoiceX becomes idle.
Clean removes the entire Cargo target directory by default. Use --dry-run to preview.
Package builds are local and signed with a disposable test key.
Apple Silicon publishes both Mac architectures by default. Test packages are native unless --with-intel is given.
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

fn cargo(op: &str) -> Command {
    let mut cmd = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cmd.args([op, "--locked"]);
    cmd
}

fn metadata() -> Result<serde_json::Value> {
    Ok(serde_json::from_str(&output(cargo("metadata").args([
        "--no-deps",
        "--format-version",
        "1",
    ]))?)?)
}

struct Project {
    version: Version,
    target: PathBuf,
}

impl Project {
    fn load() -> Result<Self> {
        let meta = metadata()?;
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
}

fn check() -> Result<()> {
    // Compile the updater and desktop integration targets without running them.
    run(cargo("check").args([
        "-p",
        "voicex-core",
        "-p",
        "voicex-desktop",
        "-p",
        "voicex-gpui",
        "--all-targets",
        "--features",
        "voicex-core/sync-repair,voicex-gpui/daily,voicex-gpui/official-updater,voicex-gpui/integration-tests",
    ]))?;
    let tree = output(cargo("tree").args([
        "-p",
        "voicex-gpui",
        "--edges",
        "normal,build",
        "--prefix",
        "none",
        "--features",
        "daily,official-updater",
    ]))?;
    for name in tree.lines().filter_map(|row| row.split_whitespace().next()) {
        ensure!(
            !matches!(
                name,
                "tauri" | "wry" | "webview2-com" | "webkit2gtk" | "voicex-sync-server"
            ) && !name.starts_with("tauri-runtime"),
            "Unexpected desktop dependency: {name}"
        );
    }
    Ok(())
}

fn test(integration: bool) -> Result<()> {
    // Both suites use the workspace default members. Keep hardware and live providers opt-in.
    let mut cmd = cargo("test");
    cmd.args(["--lib", "--bins"]);
    if integration {
        cmd.args([
            "--test",
            "polish",
            "--features",
            "voicex-gpui/integration-tests,voicex-gpui/sync-integration",
        ]);
    } else {
        cmd.args(["--features", "voicex-gpui/settings-ui-tests"]);
    }
    run(&mut cmd)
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
    // A shared Cargo target can contain an xtask from another checkout.
    // Never let that binary switch a package or publish operation to its tree.
    ensure!(
        env::current_dir()?
            .join("crates/voicex-xtask")
            .canonicalize()?
            == Path::new(env!("CARGO_MANIFEST_DIR")).canonicalize()?,
        "xtask belongs to another checkout; use a separate CARGO_TARGET_DIR"
    );
    match (action.as_str(), opts) {
        ("check", []) => check(),
        ("test", []) => test(false),
        ("integration", []) => test(true),
        ("clean", args) => clean::clean(args),
        ("dev", []) => dev::watch(),
        ("dev", args) if args == ["--no-watch"] => launch("dev", true),
        ("dev" | "release" | "lab", args) if args.is_empty() || args == ["--build-only"] => {
            launch(action, args.is_empty())
        }
        ("package", args) => {
            let dual = args.first().is_some_and(|flag| flag == "--with-intel");
            let notes = match &args[usize::from(dual)..] {
                [] => String::new(),
                [flag, path] if flag == "--notes-file" => fs::read_to_string(path)?,
                _ => bail!("{HELP}"),
            };
            Project::load()?.package(None, &notes, Platform::packages(dual)?)?;
            Ok(())
        }
        ("verify", [dir, rest @ ..]) if rest.is_empty() || rest == ["--official"] => {
            signing::verify_directory(Path::new(dir), &Project::load()?.version, !rest.is_empty())
        }
        ("publish", [tag, flag, path, rest @ ..]) if flag == "--notes-file" => {
            let skip = rest.first().is_some_and(|arg| arg == "--skip-intel");
            let publish = match &rest[usize::from(skip)..] {
                [] => false,
                [arg] if arg == "--publish" => true,
                _ => bail!("{HELP}"),
            };
            Project::load()?.publish(tag, Some(path), publish, Platform::packages(!skip)?)
        }
        ("upload-windows", [tag]) => {
            Project::load()?.publish(tag, None, false, &[Platform::Windows])
        }
        _ => bail!("{HELP}"),
    }
}

fn launch(mode: &str, start: bool) -> Result<()> {
    let exe = Project::load()?.application(mode)?;
    println!("{}", exe.display());
    if start {
        run(&mut Command::new(exe))?;
    }
    Ok(())
}
