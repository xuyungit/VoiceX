# Development

Building and running VoiceX from source. For using the app, see the
[README](../README.en.md) ([中文](../README.md)).

See the [development principles (中文)](development-principles.md) for guidance on refactoring, performance, and tests.
For connection storage and offline recovery, see [模型与服务的迁移和恢复](model-services.md).

## Native desktop (GPUI)

Use a full Git checkout and [stable Rust](https://rustup.rs/) on the target
platform. Cargo builds the desktop client and installer tools. The optional
[`voicex-tts` CLI](../README.en.md#export-mp3-from-the-command-line) is built
separately and excluded from installers and updates.

The root [Cargo workspace](../Cargo.toml) shares one `Cargo.lock` and one
`target/` directory. All members inherit the Rust edition from
`[workspace.package]` with `edition.workspace = true`. The default members are
Core, Desktop, GPUI, the sync protocol and xtask. Cargo builds the metadata
helper as a build dependency.
The sync server is a workspace member. Build it separately with
`cargo build --locked -p voicex-sync-server`. The optional
[LLM benchmark](../tools/llm-bench/README.md) uses its own lockfile and build directory.

### First build

Install the [platform prerequisites](#platform-prerequisites) below. From the
repository root, run the following in a terminal or PowerShell. These commands
leave the installed app and its data alone.

```sh
cargo xtask --help
cargo xtask dev --build-only
```

If Cargo reports `no such command: xtask`, check `git rev-parse --show-toplevel`.
Change to that directory and confirm that the checkout contains both
[`.cargo/config.toml`](../.cargo/config.toml) and
[`crates/voicex-xtask`](../crates/voicex-xtask/). The repository defines the
alias. A copied executable directory or an older checkout can lack it.
No global Cargo plugin is required.

### Daily commands

| Command | Purpose |
|---|---|
| `cargo xtask dev` | Start VoiceX with the installed profile and rebuild on source changes |
| `cargo xtask dev --no-watch` | Build and run once with the same profile |
| `cargo xtask release` | Start an optimized build with the same profile |
| `cargo xtask lab` | Run the isolated VoiceX Lab profile |
| `cargo xtask check` | Check the desktop targets, official updater, offline repair CLI and dependency tree |
| `cargo xtask test` | Run fast local tests without listening sockets or OS pasteboard access |
| `cargo xtask integration` | Run extended suites with local HTTP/WebSocket fixtures, native platform tests and isolated two-device sync |
| `cargo xtask clean` | Delete the entire Cargo target directory. Add `--dry-run` to preview |
| `cargo xtask package` | Build and validate a test installer without installing it |

Append `--build-only` to `dev`, `release` or `lab` to print the executable path
and skip launch. Only one instance can own the daily profile. Quit the installed
app before testing with that profile. Starting it can run automatic sync and
retention. Lab keeps its data separate, but global hotkeys may still overlap.

### Automatic development restarts

`cargo xtask dev` watches the desktop crates, sync protocol, shared resources
and Cargo files on macOS and Windows. Save a source file and leave the terminal
open. The current app stays usable while xtask builds and stages its replacement.
If rebuilding fails, fix the error and save again. Changes to xtask itself
require restarting the command.

VoiceX waits for dictation, injection, reading and pending saves to finish
before shutting down normally. If a restart stays pending, check for an
unfinished edit or a running task. A background instance restarts hidden.
Each restart reuses the same development path. Quit VoiceX from the tray to
stop watching. If you already have a build running outside this command,
quit it before starting the watcher.

### Debugging and packaging

For debugging, build first and point the debugger at the executable printed by
xtask so the app can find its runtime files. The default debug paths under
`target/` are `debug/VoiceX.app/Contents/MacOS/VoiceX` on
macOS and `debug/VoiceX/VoiceX.exe` on Windows. The optimized daily build uses
`release/` in place of `debug/`. A custom `CARGO_TARGET_DIR` changes the base path.

Local Release and Lab builds use ThinLTO. Test and official packages use full
LTO to reduce download size at the cost of a longer link step.

Build the test installer on its target platform. The package check uses temporary
data. Launching an installed test package normally will use the daily profile.
The test package has no automatic updater. See the [release guide](../RELEASE.md)
for artifact verification, signing and publication. Keep the version unchanged
between release decisions and identify development builds by Git commit.

### Build cache cleanup

**`cargo xtask clean` now deletes files immediately.** It runs `cargo clean`
on the whole target directory, including dependencies, bundled apps, cached
engines, installers and any other files stored there. Quit running builds
of VoiceX first. If you set `CARGO_TARGET_DIR`, check its location before
cleaning, especially if other projects share it.

| Command | Scope |
|---|---|
| `cargo xtask clean --dry-run` | Estimate the cleanup size. Add `-v` to list files |
| `cargo xtask clean --profile dev` | Delete `target/debug/`, including test builds and the debug app |
| `cargo xtask clean --release` | Delete `target/release/` |
| `cargo xtask clean` | Delete all of `target/` |

You can combine `--dry-run` with either profile. The old `--apply` and
`--if-over-gib` options are no longer accepted. To skip building xtask itself,
use `cargo clean` directly with the same options.

### Platform prerequisites

On macOS install Xcode command line tools. Reuse the existing VoiceX
code signing certificate. For a new development machine run
`bash scripts/setup-macos-local-signing.sh`. A disposable check can use
`LAB_SIGN_IDENTITY=-` without stable app permissions. The first Apple Silicon build
downloads the pinned Qwen engine into the Cargo target directory and verifies
the archive and executable. Users download speech models separately.

On an Intel Mac, use the same native commands. Run `cargo xtask package` and
`cargo xtask verify target/package/test` to build and verify the local
`*_x86_64.dmg` and update archive. Intel builds use the transcribe.cpp CPU
backend, the only local speech engine bundled for Intel. The Qwen CLI, X-ASR,
NeuTTS and MLX engines are unavailable. Both Mac releases are signed on Apple Silicon.
Official updates select the architecture of the installed binary.

On Apple Silicon, prepare the Intel target once for dual packaging. With a
rustup-managed compiler, run `rustup target add x86_64-apple-darwin`. If
your native compiler only ships the host standard library (e.g. Homebrew),
install its matching rustup toolchain without switching the default:

```sh
rustup toolchain install "$(rustc --version | cut -d' ' -f2)" --profile minimal --target x86_64-apple-darwin
```

Run `cargo xtask package --with-intel` and
`cargo xtask verify target/package/test-macos`. The cross-build uses
`target/mac-intel` for its own Cargo cache. To reclaim just that space,
use `cargo clean --target-dir target/mac-intel` (adjust for `CARGO_TARGET_DIR`).
No Rosetta installation is required. See [release checks](../RELEASE.md)
for the difference between local static checks and native Intel validation.

The Intel libraries and contract in
`crates/voicex-desktop/vendor/transcribe-cpp/macos-x86_64` come from
[transcribe.cpp v0.6.0](https://github.com/handy-computer/transcribe.cpp/releases/tag/v0.6.0),
`transcribe-native-0.6.0-macos-x86_64-cpu.tar.gz` (SHA-256
`0b5382a82b973c6d2bed58a6fb309af0eb863fc3296a220d5f548dc2c7c3967f`).

On Windows x64 use the Rust MSVC toolchain and install Visual Studio C++ Build
Tools with the Windows SDK, CMake and the MSVC redistributables. With CMake 4 set
`$env:CMAKE_POLICY_VERSION_MINIMUM = '3.5'`. To package, put NSIS 3 on PATH or
point `MAKENSIS` at makensis.exe. Set `VCToolsRedistDir` if using a custom
VC installation.

### Validation

For a focused change, run Cargo directly, for example
`cargo test --locked -p voicex-desktop --lib tts::render`.
Before committing native code, run `cargo xtask check` and `cargo xtask test`.
Test timing rules with explicit events or a virtual clock. Run
`cargo xtask integration` separately for real timers, local HTTP/WebSocket
listeners, OS pasteboard access and two-device sync. Tests requiring credentials,
real microphones or live cloud services stay opt-in.

Pushes to `main` and pull requests run one Linux job. Changes limited to
Markdown, `docs/` and `assets/screenshots/` skip automatic CI. The Linux job runs
`cargo fmt --all -- --check` and tests the core, sync protocol and sync server,
including the server's loopback tests. To run the same tests locally, use
`cargo test --locked -p voicex-core -p voicex-sync-protocol -p voicex-sync-server --all-features`.

Run **ci** manually to include macOS and Windows. Both run `cargo xtask check`
and `cargo xtask test`. Select **integration** to run `cargo xtask integration`
in place of the offline suite. Pull requests only restore caches. The separate
**windows-release** workflow builds test installers on request and automatically
packages published stable [releases](../RELEASE.md).

### Linux development without the GUI

On Linux you can also test the desktop library's speech protocols, audio
processing, reading and download logic. On Debian 13, install the development
dependencies alongside stable Rust, then run from the repository root:

```sh
sudo apt-get install build-essential cmake pkg-config libssl-dev libasound2-dev libevdev-dev libx11-dev libxi-dev libxtst-dev libxdo-dev libxkbcommon-dev libxrandr-dev libxcb1-dev libxkbcommon-x11-dev
cargo check --locked -p voicex-desktop --all-targets
cargo test --locked -p voicex-desktop --lib --features integration-tests
```

The integration suite uses local test servers. Tests requiring live providers,
audio devices or native models stay opt-in. Use macOS or Windows for the GPUI
app, global hotkeys, cross-application input and HUD behavior.

### Focused checks

- [Reading and captions](tts-regression-testing.md) covers speech, selection and HUD checks.
- [TTS voice catalogs](tts-voice-catalogs.md) compares the current providers and their documented discovery APIs.
- [Post-edit capture](../scripts/post-edit/README.md) covers native editors and browser fixtures.
- [Desktop probes](../crates/voicex-gpui/scripts/README.md) exercise an isolated Lab build.
- [Sync operations](../sync-server/README.md) includes offline repair of a device snapshot.
- Run `cargo test --locked --manifest-path tools/llm-bench/Cargo.toml` for the optional benchmark.

For an upgrade rehearsal, [rehearse-profile.py](../scripts/rehearse-profile.py)
extracts the previous release from Git and builds both readers offline. It
requires Python 3.12+, Git history, tar and cached dependencies for both versions.
Run `uv run python scripts/rehearse-profile.py --help` for the backup and check
commands. Keep backups private. The rehearsal writes only to restored copies.

### Technical references

Use the linked measurements to understand implementation choices. Model
availability, limits and prices reflect the dates of the experiments.

| Topic | Reference |
|---|---|
| Keyboard and text input | [Hotkey conflict audit and retests](hotkey-conflict-audit-2026-12-17.md) · [macOS text injection](macos-text-injection-notes.md) |
| Speech recognition and synthesis | [Qwen-Audio 3.1 protocol and token measurements](qwen-audio-3.1-research-2026-09-23.md) |
| Reading providers | [Alibaba Cloud synthesis](aliyun-tts-provider-research-2026-08-13.md) · [MiMo streaming and truncation](mimo-tts-provider-research-2026-08-14.md) |
| Dictation cleanup and translation | [Reasoning settings and endpoint measurements](llm-reasoning-knobs-2026-09-20.md) |

## Project structure

| Location | Responsibility |
|---|---|
| [voicex-gpui](../crates/voicex-gpui/) | Desktop entry point, windows, HUD, session coordination and the optional `voicex-tts` binary |
| [voicex-desktop](../crates/voicex-desktop/) | Native adapters, audio, ASR, speech rendering, platform icons, protocol definitions and vendored runtimes |
| [voicex-core](../crates/voicex-core/) | Settings, storage, dictation, post-edit tracking, Sync V2 client and optional repair CLI |
| [voicex-build](../crates/voicex-build/) | Build metadata |
| [voicex-xtask](../crates/voicex-xtask/) | Build, test, package, sign and publish commands |
| [sync-protocol](../sync-protocol/) and [sync-server](../sync-server/) | Shared wire format and self-hosted relay |
| [assets](../assets/) | Shared configuration, update verification key and README screenshots |
| [scripts](../scripts/) | Signing setup, upgrade rehearsal and platform probes |
| [tools/llm-bench](../tools/llm-bench/) | Standalone correction benchmark |

### Static resources

Rust embeds the JSON in [assets/config](../assets/config/) at build time.
The desktop app runs without the source checkout. Editing these files requires
a rebuild and does not edit a user's saved settings.

| Location | Contents |
|---|---|
| [asr](../assets/config/asr/) | Built-in recognition options and dictionary rules, local model manifests and checksums |
| [llm](../assets/config/llm/) | Service defaults, migration values and shared prompts. Lists returned by provider APIs are cached in the profile database. |
| [reading](../assets/config/reading/) | Reading limits, error messages, summary prompts and Seed-TTS voices |
| [mac_hotkey_names.json](../assets/config/mac_hotkey_names.json) | macOS key labels |

Keep test data in its owning crate, for example [GPUI fixtures](../crates/voicex-gpui/fixtures/).
Use [profile::models_dir](../crates/voicex-gpui/src/profile.rs) for downloaded models and runtimes. Daily macOS builds keep them in `~/Library/Application Support/com.voicex.models/`, outside the `.app` data directory. Windows and Lab builds use `models/` in their profile.
For an isolated test, pass the existing file to the [Lab probes](../crates/voicex-gpui/scripts/README.md).
