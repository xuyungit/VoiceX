# Optional macOS MLX runtimes

ASR downloads a worker for Apple Silicon on macOS 15 or later. Application builds only consume the [pinned catalogue](../../assets/config/asr/qwen_mlx.json). The worker, libraries, kernels and checkpoints live outside the app. The [model manager](../../crates/voicex-desktop/src/asr/qwen_mlx/models.rs) publishes them together after verification.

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

## Qwen3-TTS CustomVoice

The [TTS catalogue](../../assets/config/reading/qwen_mlx.json) pins four independently removable packages. The native runtime includes the synthetic voice codes. The two BF16 CustomVoice checkpoints share a byte-identical speech tokenizer. Each install checks the declared lengths and SHA-256 hashes. The worker expects the model directories and `speech_tokenizer` to be siblings. No MLX library, model, or preset is linked into the app.

Use the upstream build above and a separate Sonic checkout. Set `weights` to a directory containing `0.6b`, `1.7b` and `speech_tokenizer`. For each entry in the catalogue's `models`, copy the listed files from its pinned revision, stripping the specified prefix. An existing verified VoiceX installation has the same layout.

```sh
mkdir -p target/qwen-tts
git clone https://github.com/waywardgeek/sonic.git target/qwen-tts/sonic
git -C target/qwen-tts/sonic checkout --detach b93885dcb70aae50c6f76b0fe4e0868f029a077e
uv run --python 3.12 python tools/qwen-mlx/package.py "$build/omni" "$build/work" 0.1.0 --tts "$weights"
```

The builder generates the presets from fixed synthetic sentences on the build Mac. Each piece starts with the same preset in both the talker and decoder. The decoder discards the reference frames before emitting 24 kHz mono PCM. Sonic changes playback speed across codec chunks without changing the sample rate. Only 1.7B accepts style instructions.

For an update, use a new runtime version. Inspect the archive under `target/qwen-tts/runtime`, publish that archive as a stand-alone prerelease tagged `mlx-tts-runtime-<version>` and copy the generated `runtime.json` into the catalogue's `runtime` key. Do not publish the weights or build tree. Verify installation and two-piece synthesis in a scratch directory on a supported Mac. A fresh install of both sizes downloads about 6.38 GB.

```sh
VOICEX_QWEN_TTS_TEST_ROOT="$PWD/target/qwen-tts/scratch" \
  cargo test -p voicex-desktop install_qwen_tts_from_upstream -- --ignored
```
