# Desktop probes

Use an unlocked test desktop. From the workspace root build with
`cargo xtask lab --build-only`. The scripts use Python 3.12+ via uv.
They keep logs and profiles in temporary directories. Close other Lab
instances before running interactive cases.

```sh
uv run python crates/voicex-gpui/scripts/lab.py hud
```

The HUD probe shows a synthetic failure and retry in each style. It checks
visibility, focus and submitted frames. It cannot measure physical display timing.

For speech probes set these environment variables in the same terminal.

- `LAB_MODEL` points to the first Q4 model listed in the [catalog](../../../assets/config/asr/transcribe_cpp.json).
- `LAB_SPEECH` points to a synthetic mono PCM16 WAV, using an absolute path.
- `LAB_EXPECT` is a unique phrase in the expected transcript.

The probe checks the model hash and stages a temporary copy of Lab. On macOS,
set `LAB_SIGN_IDENTITY` to a trusted local identity for input tests. The default
temporary signature is ad hoc. No model is added to the original app.

The isolated Rust recognition test uses the same `LAB_MODEL` input. Point it
at an existing installation. Only the temporary copy is managed by the test.
On macOS, after building Lab, run

```sh
export LAB_MODEL="$HOME/Library/Application Support/com.voicex.app/models/transcribe-cpp/qwen3-asr-0.6b-q4_k_m/Qwen3-ASR-0.6B-Q4_K_M.gguf"
cargo test --locked -p voicex-gpui --bin voicex-gpui --features settings-ui-tests bundled_q4_or_managed_install_recognizes_the_probe_in_an_isolated_lab -- --ignored
```

On Windows set `$env:LAB_MODEL` to the corresponding file under
`%APPDATA%\com.voicex.app\models\transcribe-cpp\` and run the same Cargo command.
Set `LAB_TEST_UNBUNDLED_RUNTIME` to test a specific packaged `transcribe-cpp`
directory without bundled weights instead of the Lab runtime.

| Argument to `lab.py` | Checks |
|---|---|
| `polish` | Correction and translation with a loopback service, success and HTTP 401. Add `--events-only` to skip render checks. |
| `translation` (Mac) | Double tap, switching between two test editors and a private pasteboard. Options include `--bridge` and `--new-copy`. |
| `input` (Mac) | **Sends real F8 and Esc.** Use only with F8 free and input permissions granted. Options include `--tap` and `--new-copy`. |

For an existing Lab trace, run `uv run python crates/voicex-gpui/scripts/timings.py trace.tsv`.
Set `--hz` for the target frame rate. Add `--input` for injection timings from
a trace or a debug log. Treat the results as callback and dispatch measurements.
