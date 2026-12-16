# Development

Building and running VoiceX from source. For using the app, see the
[README](../README.en.md) ([中文](../README.md)).

See the [development principles (中文)](development-principles.md) for guidance on refactoring, performance, and tests.

## Native desktop (GPUI)

Use a full Git checkout and [stable Rust](https://rustup.rs/) on the target
platform. The GPUI client, TTS CLI and installer tooling build without Node.js,
pnpm, WebView or the Tauri CLI.

The root [Cargo workspace](../Cargo.toml) shares one `Cargo.lock` and one
`target/` directory. All members inherit the Rust edition from
`[workspace.package]` with `edition.workspace = true`. The default members are
Core, Desktop, GPUI, the sync protocol and xtask. Cargo builds the metadata
helper as a build dependency.
The sync server is a workspace member. Build it separately with
`cargo build --locked -p voicex-sync-server`. The legacy Tauri shell and
`tools/llm-bench` keep their own lockfiles and build directories.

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
| `cargo xtask check` | Check the client, official updater, desktop integration targets and dependency tree |
| `cargo xtask test` | Run fast local tests without listening sockets or OS pasteboard access |
| `cargo xtask integration` | Run extended suites with local HTTP/WebSocket fixtures, native platform tests and isolated two-device sync |
| `cargo xtask clean` | Preview workspace dev/test artifacts eligible for cleanup |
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

Build the test installer on its target platform. The package check uses temporary
data. Launching an installed test package normally will use the daily profile.
The test package has no automatic updater. See the [release guide](../RELEASE.md)
for artifact verification, signing and publication. Keep the version unchanged
between release decisions and identify development builds by Git commit.

### Build cache cleanup

Run `cargo xtask clean` to preview, then `cargo xtask clean --apply` to remove
the workspace packages' dev/test artifacts, including current builds. Cargo
will rebuild them on demand. This keeps third-party dependencies, the running
xtask, release builds, bundled apps, models and installers. Use the same
`CARGO_TARGET_DIR` as the build. Old per-crate directories are outside its scope.

Use `cargo xtask clean --apply --if-over-gib 12` to clean only when Cargo's
estimate exceeds 12 GiB. Hard links can make actual savings smaller.

### Platform prerequisites

On Apple Silicon install Xcode command line tools. Reuse the existing VoiceX
code signing certificate. For a new development machine run
`bash scripts/setup-macos-local-signing.sh`. A disposable check can use
`LAB_SIGN_IDENTITY=-` without stable app permissions. The first app build
downloads the pinned Qwen engine into the Cargo target directory and verifies
the archive and executable. Users download speech models separately.

On Windows x64 use the Rust MSVC toolchain and install Visual Studio C++ Build
Tools with the Windows SDK, CMake and the MSVC redistributables. With CMake 4 set
`$env:CMAKE_POLICY_VERSION_MINIMUM = '3.5'`. To package, put NSIS 3 on PATH or
point `MAKENSIS` at makensis.exe. Set `VCToolsRedistDir` if using a custom
VC installation.

### Validation

For a focused change, run Cargo directly, for example
`cargo test --locked -p voicex-desktop --lib tts::render`.
Before committing native code, run `cargo xtask check` and `cargo xtask test`.
Push and pull request CI run the native checks and offline tests. Test timing
rules with explicit events or a virtual clock. Run `cargo xtask integration`
separately for real timers, local HTTP/WebSocket listeners, OS pasteboard access
and two-device sync. The same suite is available through the **integration**
checkbox on a manual **ci** workflow run. That job runs the expanded suite once.
Only the expanded suite builds the sync server for two-device tests. Tests
requiring credentials, real microphones or live cloud services stay opt-in.
Run `cargo test --locked -p voicex-sync-server` for the server's own tests.

CI caches native dependencies from the workspace root. Windows packaging
and the legacy shell use separate caches. Pull requests only restore caches.
The first build after switching to the workspace will populate the new target
directory. Older per-crate targets may still contain Lab models and packages.

For a cutover rehearsal, [rehearse-profile.py](../scripts/rehearse-profile.py)
builds the pinned Tauri release and the current GPUI test binary offline.
It runs only on temporary copies of a verified backup. See the script for
prerequisites and the capture and check commands.

## Legacy Tauri client

Only follow this section when working on the retained Vue and Tauri project.
Skip it for GPUI work, including when a compatibility script in `package.json`
forwards to Cargo. For a local optimized GPUI build, use
`cargo xtask release --build-only` directly.

<details>
<summary>Legacy prerequisites, commands and scripts</summary>

### Tech stack

| Layer | Technology |
|---|---|
| Frontend | Vue 3 · TypeScript · Naive UI · Vite |
| Desktop shell | Tauri 2 (Rust) |
| Audio capture | cpal · Opus (OggOpus) · 16 kHz mono |
| Sync server | Rust · Axum · SQLite |

### Prerequisites

- [Node.js](https://nodejs.org/) (LTS)
- [pnpm](https://pnpm.io/)
- [Rust](https://rustup.rs/) (stable)
- Tauri 2 system dependencies: [Tauri Prerequisites](https://v2.tauri.app/start/prerequisites/)

### Getting started

```bash
# Install JS dependencies
pnpm install

# Frontend only (without the native backend)
pnpm dev

# Start the desktop dev environment (also starts the frontend)
pnpm tauri dev

# Production build (type check + frontend bundle, then the desktop app)
pnpm build
pnpm tauri build
```

On Apple Silicon Macs, `pnpm tauri dev` also prepares the pinned Qwen engine
before launching: it downloads and verifies a missing engine, then reuses the
verified copy on later starts. Debug reads it from
`src-tauri/binaries/qwen-asr-aarch64-apple-darwin`; Release bundles that same
engine inside the app. Neither searches PATH or uses a separate system install.
Use the `pnpm tauri` entry point: direct `cargo run` skips engine preparation.
Models are downloaded separately in settings and shared by Debug and Release
through the app data directory. Windows skips Qwen engine preparation.

#### Rust development cache

Run these commands from the repository root on macOS or Windows:

```sh
pnpm clean:rust                         # preview
pnpm clean:rust --apply                 # clean the desktop package's dev/test artifacts
pnpm clean:rust --apply --if-over-gib 12 # clean only above Cargo's estimated 12 GiB
```

The last command can run unattended between development sessions. Choose a
threshold above your usual working set. Cargo's estimate can exceed the disk
space recovered. The next build recompiles VoiceX and reuses its compiled
dependencies. Release bundles and other target architectures stay in their own
directories. The command uses Cargo's configured target and build directories;
if you set `CARGO_TARGET_DIR` for development, use the same value for cleanup.

On macOS, Rust packs development and test line tables into dSYM bundles so
repeated links can replace the previous symbols. Incremental compilation stays
enabled.

### macOS permissions during development

VoiceX needs Microphone, Accessibility, and Input Monitoring; in the app, the
Overview setup card and drag helper walk through them (see
[permission-onboarding-2026-11-07.md](./permission-onboarding-2026-11-07.md)).
Two things differ for builds you make yourself:

- `pnpm tauri dev` runs a bare binary from `target/`, not an `.app` bundle, so
  macOS charges the permissions to the terminal that launched it. Grant them to
  that terminal app.
- Release builds refuse to start outside `/Applications/VoiceX.app`, so that
  permission grants stay attached to one stable path.

#### Local signing (recommended)

macOS ties permission grants to the app's code signature. Without a stable
signature every rebuild looks like a different app and **all three permissions
have to be granted again**. Signing with a persistent local certificate keeps
them across rebuilds:

```bash
# One-time setup: create a local code-signing identity in your Keychain
pnpm mac:setup-signing

# Build the signed GPUI release locally without installing it
pnpm mac:build-local

# Build and install the legacy Tauri shell in /Applications
pnpm tauri:mac:build-local
```

`mac:setup-signing` creates a self-signed certificate named "VoiceX Local Code
Signing" in your login keychain (once). `tauri:mac:build-local` builds a Tauri release,
signs it with that identity, and installs it to `/Applications` with the
quarantine flag removed. To produce only a DMG without installing, run
`pnpm tauri build --bundles dmg`.

> Local signing is for development and personal builds. Distribution builds
> should use an Apple Developer certificate and notarization.

### Windows build

No code signing is needed for local development. Build with PowerShell:

```powershell
.\scripts\Build-VoiceX.ps1
```

### Legacy README screenshots

The [screenshot scripts](../scripts/screenshots/README.md) render the Vue
frontend with an in-memory backend fixture.

</details>

## Project structure

```
crates/voicex-gpui/      # Native desktop client and HUD
crates/voicex-core/      # Shared application logic, storage and Sync V2
crates/voicex-desktop/   # Desktop adapters, speech services and TTS CLI source
  proto/                 # Google Cloud Speech gRPC definitions
  vendor/                # Patched rdev and transcribe.cpp runtime
crates/voicex-build/     # Shared build metadata
crates/voicex-xtask/     # Native development, testing and packaging commands
sync-protocol/           # Shared Sync V2 wire format
src/                     # Legacy Vue frontend and shared assets in src/shared/
src-tauri/               # Legacy Tauri shell and its tests
sync-server/             # Self-hosted history sync server
tools/llm-bench/         # LLM correction benchmark
scripts/                 # Build, signing and screenshot helpers
docs/                    # Development guides, design notes and research
```
