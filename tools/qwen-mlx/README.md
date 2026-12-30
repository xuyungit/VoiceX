# Optional macOS MLX runtime

VoiceX downloads a worker for Apple Silicon on macOS 15 or later. Application builds only consume the [pinned catalogue](../../assets/config/asr/qwen_mlx.json). The worker, libraries, kernels and checkpoints live outside the app. The [model manager](../../crates/voicex-desktop/src/asr/qwen_mlx/models.rs) publishes them together after verification.

## Building an independent runtime

Run from the VoiceX root on an Apple Silicon Mac with Xcode, the Metal toolchain, Git and uv. Use a separate build tree for the upstream dependencies. The upstream script manages its own checkouts inside that tree. This example uses a fresh directory.

```sh
mkdir -p target
build="$(mktemp -d "$PWD/target/omni.XXXXXX")"
git clone --filter=blob:none --no-checkout https://github.com/sgl-project/sglang-omni.git "$build/omni"
git -C "$build/omni" checkout --detach 8a301c06c28ed08820e3dbcf54426e9df4898122
MACOSX_DEPLOYMENT_TARGET=15.0 bash "$build/omni/sglang_omni_mlx/native/scripts/build_runtime.sh" "$build/runtime" "$build/work"
uv run --python 3.12 python tools/qwen-mlx/package.py "$build/omni" "$build/work" 0.1.0
```

The script takes the compile and link flags from the pinned Ninja target. It applies [the streaming changes](realtime.patch) to a build copy, links the stdin worker and uses the vendored transcribe.cpp CPU VAD. It disables the upstream GPU clock hold and uses a two-second acoustic window without modifying the upstream model files. It strips the local Metal search path, ad-hoc signs the native files, and packages just the runtime and notices. Archives and generated metadata go to `target/voicex-mlx-build/`.

Use a new version for changed bytes. Update only the catalogue's `runtime` object from `runtime.json` and distribute the matching archive on the GitHub prerelease tagged `mlx-asr-runtime-<version>`. The application checks both archive and extracted file hashes. The checkpoint repositories and revisions are pinned separately. Each checkpoint file must have the correct relative path, byte size and SHA-256.

## Validation

These opt-in tests share a scratch installation. The first downloads about 1.02 GB and the second exercises the built-in audio sample, cancellation and retry. Run each test in its own process. The ordinary settings UI tests simulate missing and installed states without network access.

```sh
export VOICEX_MLX_TEST_ROOT="$(mktemp -d "$PWD/target/managed-mlx.XXXXXX")"
cargo test -p voicex-desktop install_mlx_from_upstream -- --ignored
cargo test -p voicex-gpui --features settings-ui-tests mlx_sample_cancel_and_retry -- --ignored
```

## Process contract

One worker serves one recording. The two positional arguments are the main and draft checkpoint directories. Standard input starts with one UTF-8 JSON line containing `segment_seconds`, `refresh_ms`, `rollback`, `matched_only` and `context`, followed by mono 16 kHz signed little-endian PCM16. EOF finalizes the remaining audio. The worker writes JSON lines to stdout. A partial contains cumulative text and the confirmed UTF-8 byte length. The terminal text must match the last confirmed prefix. The app rejects prefix changes. Dictionary contents stay off the command line.

With a 60 s target, the worker looks back at 55–65 s after receiving 70 s of audio. It chooses a pause when available, otherwise the quietest 100 ms. The next block starts at the selected sample. The two-second encoder window and preview interval are independent of this confirmation rule.
