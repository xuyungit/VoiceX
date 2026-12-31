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
uv run --python 3.12 python tools/qwen-mlx/package.py "$build/omni" "$build/work" 0.2.0 --tts "$weights"
```

The [voice catalogue](../../assets/config/reading/qwen_mlx_voices.json) supplies the speaker IDs and native locales to both the app and the builder. The builder sends [localized sentence pairs](tts/references.json) to the worker's `--prepare` mode on stdin. Each checkpoint generates its own natural and technical references. Dylan and Eric use their dialect tokens. Only 1.7B accepts style instructions.

The host supplies a single language for the entire read. Regular reading defaults to Qwen's `Auto` mode and accepts a manual language in Advanced. Preview uses the selected language or the speaker's native sample in Auto. Translation uses the target language. Summary uses the configured output language, resolving the UI locale when requested and using Auto for the source-language option.

The worker selects a reference once before processing text. Auto uses the native reference and lets the model handle dialect speakers. With explicit Chinese or English, Ono Anna and Sohee use their respective additional references for better pronunciation. Other selections retain the native reference. No per-piece language detection or reference changes occur, including retries. When changing the catalogue, decode the references and check multilingual and mixed-language readings on both sizes.

Each reading attempt gets a fresh [stream](tts/stream.h). The talker uses the preset and the decoder consumes its last 25 frames once, discarding that prefix from the 24 kHz mono PCM. Subsequent batches contain new frames only. Each attention layer retains its own keys and values with continuous rotary positions. Each causal convolution retains the input rows required by its kernel, including the stride phases of transposed convolutions.

For a decoder regression, keep the voice, seed and generated codes fixed. Compare the unscaled PCM against a single decode of the prefix and all codes. Vary the batch size, cross the attention window and include a partial final batch. Expect identical sample counts and small floating point differences. Check time stretching independently. Sonic receives one 1920-sample frame per write and flushes only at the end of a successful piece.

Keep the packaging sampler separate from reading. Check the hash of `voices.json` against the previous catalogue when changing reading parameters. Both reading samplers use the pinned SGLang-Omni defaults (temperature 0.9, top-k 50, top-p 1.0). The talker applies a repetition penalty of 1.05.

### TTS process contract since 0.2.0

The first JSON line sets voice, style, instructions, speed and the required `language` (for example `Auto`, `English` or `Chinese`) for the read. The stateful worker also requires `batch_frames` (1–25). The [host](../../crates/voicex-desktop/src/tts/qwen_mlx/mod.rs) specifies a uniform batch size and waits for one batch worth of speed-adjusted PCM at startup and on recovery from starvation. End of stream releases shorter tails. Send one `[text, seed]` line per attempt. Each little-endian u32 count precedes that many mono f32 samples. Zero completes the piece. A count of `0xffffffff` ends a failed attempt and is followed by two u32 fields, the [failure code](tts/quality.h) and generated frame count. EOF during a piece indicates a broken stream.

The worker measures 80 ms frames before speed and volume changes. It rejects 3.2 seconds below −60 dBFS, or 3.2 seconds below −50 dBFS with one dominant main code (at least half the frames). Any continuous run below −50 dBFS lasting six seconds also fails. Checks happen at decoder chunk boundaries. Non-finite samples, wholly silent output and hitting the generation limit also fail.

The first seed is 470. While more than one second of earlier audio remains queued, the host can hold the next piece before committing audio and captions. A reported failure may retry once with seed 471 if nothing from the attempt reached playback. A committed failure or failed retry stops the read with an error. Logs identify the piece and cause without its text.

Run the detector test without MLX or weights.

```sh
mkdir -p target/qwen-tts
c++ -std=c++17 tools/qwen-mlx/tts/quality_test.cpp -o target/qwen-tts/quality-test
target/qwen-tts/quality-test
```

### Distributing a TTS runtime

For an update, use a new runtime version. Inspect the archive under `target/qwen-tts/runtime`, publish that archive as a stand-alone prerelease tagged `mlx-tts-runtime-<version>` and copy the generated `runtime.json` into the catalogue's `runtime` key. Do not publish the weights or build tree. Verify installation and two-piece synthesis in a scratch directory on a supported Mac. A fresh install of both sizes downloads about 6.38 GB.

```sh
VOICEX_QWEN_TTS_TEST_ROOT="$PWD/target/qwen-tts/scratch" \
  cargo test -p voicex-desktop install_qwen_tts_from_upstream -- --ignored
```

Run the playback check in a separate process with both sizes already installed in that scratch directory. It uses zero application gain on the default audio device, cancels a read, then checks that the next read advances to the second caption.

```sh
VOICEX_QWEN_TTS_TEST_ROOT="$PWD/target/qwen-tts/scratch" \
  cargo test -p voicex-desktop local_playback_cancel_and_resume -- --ignored
```
