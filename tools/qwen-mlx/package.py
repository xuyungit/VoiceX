"""Build only the optional VoiceX worker, from a pinned SGLang-Omni native build."""

import argparse
import concurrent.futures
import hashlib
import json
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import tarfile

OMNI = "8a301c06c28ed08820e3dbcf54426e9df4898122"
HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
VAD = ROOT / "crates/voicex-desktop/vendor/transcribe-cpp"
OUT = ROOT / "target/voicex-mlx-build"
SONIC = "b93885dcb70aae50c6f76b0fe4e0868f029a077e"
SONIC_DIR = ROOT / "target/qwen-tts/sonic"
TTS_VOICES = ROOT / "assets/config/reading/qwen_mlx_voices.json"


def prepare_voices(worker, model):
    voices = json.loads(TTS_VOICES.read_bytes())
    scripts = json.loads((HERE / "tts/references.json").read_bytes())

    def generate(prompts):
        return json.loads(
            subprocess.check_output(
                [worker, model, "--prepare"],
                input=json.dumps(prompts, ensure_ascii=False).encode(),
            )
        )

    native, extra = {}, {}
    for voice in voices:
        locale = voice["locale"]
        prompt = scripts[locale.split("-")[0]].copy()
        # Auto lets the model's speaker table supply its dialect token.
        if "-x-" in locale:
            prompt["language"] = "Auto"
        native[voice["id"]] = prompt
        for code in voice.get("additional_references", []):
            extra.setdefault(code, {})[voice["id"]] = scripts[code]

    profiles = generate(native)
    for code, prompts in extra.items():
        for name, styles in generate(prompts).items():
            profiles[name][scripts[code]["language"]] = styles
    return profiles


def patched(source, old, new):
    text = source.read_text()
    assert text.count(old) == 1, source
    (OUT / source.name).write_text(text.replace(old, new))


def build(omni, work, worker, tts):
    if (
        subprocess.check_output(["git", "-C", omni, "rev-parse", "HEAD"])
        .decode()
        .strip()
        != OMNI
    ):
        raise SystemExit(f"Expected sglang-omni {OMNI}")
    src = omni / "sglang_omni_mlx/native/src"
    cmake = work / "cmake"
    # Reuse the upstream compiler flags and dependency list. Link only our
    # stdin worker, with no HTTP server, capture or device enumeration.
    target = "qwen3_tts_server" if tts else "qwen3_asr_server"
    commands = subprocess.check_output(
        [work / "venv/bin/ninja", "-C", cmake, "-t", "commands", target],
        text=True,
    ).splitlines()
    cc = shlex.split(next(c for c in commands if c.endswith(f"/{target}.cpp")))
    flags = cc[: cc.index("-MD")] + ["-I" + str(HERE)]
    link = shlex.split(commands[-1])[2:-2]
    deps = [x for x in link[link.index("-o") + 2 :] if not x.startswith("-Wl,-rpath,")]
    mlx = Path(next(x for x in deps if x.endswith("/libmlx.dylib"))).parent
    extra = []
    libs = VAD / "macos-aarch64"
    if tts:
        if (
            subprocess.check_output(
                ["git", "-C", SONIC_DIR, "rev-parse", "HEAD"], text=True
            ).strip()
            != SONIC
        ):
            raise SystemExit(f"Expected Sonic {SONIC}")
        folder = OUT / "qwen3_tts"
        folder.mkdir(exist_ok=True)
        for file in (src / "qwen3_tts").glob("qwen3_tts_*"):
            if file.stem != "qwen3_tts_server":
                shutil.copyfile(file, folder / file.name)
        subprocess.run(
            ["patch", "-s", "-p0", "-i", HERE / "tts/customvoice.patch"],
            cwd=folder,
            check=True,
        )
        flags[1:1] = ["-I" + str(OUT), "-I" + str(SONIC_DIR)]
        subprocess.run(
            [
                "cc",
                "-O3",
                "-arch",
                "arm64",
                "-mmacosx-version-min=15.0",
                "-c",
                SONIC_DIR / "sonic.c",
                "-o",
                OUT / "sonic.o",
            ],
            check=True,
        )
        extra = [OUT / "sonic.o"]
        sources = [
            HERE / "tts/main.cpp",
            folder / "qwen3_tts_model.cpp",
            folder / "qwen3_tts_codec.cpp",
        ]
    else:
        subprocess.run(
            [
                "patch",
                "-s",
                "-o",
                OUT / "realtime.cpp",
                src / "qwen3_asr/realtime.cpp",
                HERE / "realtime.patch",
            ],
            check=True,
        )
        # Choose upstream's idle GPU implementation and a 2 s acoustic attention
        # window. Keep the downloaded model config byte-identical to upstream.
        patched(src / "common/gpu_clock.cpp", "#ifdef __APPLE__", "#if 0")
        patched(
            src / "qwen3_asr/qwen3_asr_model.cpp",
            'audio.at("n_window_infer").get<int>()',
            "200",
        )

        sources = [
            HERE / "main.cpp",
            OUT / "realtime.cpp",
            OUT / "gpu_clock.cpp",
            OUT / "qwen3_asr_model.cpp",
        ]
        extra = [libs / "libtranscribe.dylib"]

    def compile_object(path):
        obj = OUT / (path.stem + ".o")
        subprocess.run([*flags, "-o", obj, "-c", path], cwd=cmake, check=True)
        return obj

    with concurrent.futures.ThreadPoolExecutor(4) as pool:
        objs = list(pool.map(compile_object, sources))
    subprocess.run(
        [
            *link[: next(i for i, x in enumerate(link) if x.endswith(".o"))],
            *objs,
            "-o",
            OUT / worker,
            "-Wl,-rpath,@loader_path",
            "-Wl,-dead_strip",
            *deps,
            *extra,
        ],
        cwd=cmake,
        check=True,
    )
    # Remove MLX's build-tree fallback. Its normal first lookup is colocated.
    data = (mlx / "libmlx.dylib").read_bytes()
    data = re.sub(
        rb"/[^\0]+/mlx-build/mlx/backend/metal/kernels/+mlx\.metallib\x00",
        lambda m: bytes(len(m[0])),
        data,
    )
    (OUT / "libmlx.dylib").write_bytes(data)
    files = [OUT / worker, OUT / "libmlx.dylib"]
    for p in [] if tts else sorted(libs.glob("*.dylib")):
        files.append(Path(shutil.copyfile(p, OUT / p.name)))
    for p in files:
        if bytes(Path.home()) in p.read_bytes():
            raise ValueError(f"local path in {p.name}")
        subprocess.run(["codesign", "-f", "-s", "-", p], check=True)
        subprocess.run(["codesign", "--verify", p], check=True)
    files.append(mlx / "mlx.metallib")
    if tts:
        # A deployable tree also needs the Metal library next to the worker.
        shutil.copyfile(mlx / "mlx.metallib", OUT / "mlx.metallib")
        profiles = {
            size: prepare_voices(OUT / worker, tts / size)
            for size in ("0.6b", "1.7b")
        }
        (OUT / "voices.json").write_text(json.dumps(profiles, ensure_ascii=False))
        files.append(OUT / "voices.json")
    else:
        files.append(VAD / "silero-vad-v6.2-F32.gguf")
    return files


def notices(omni, work, tts):
    deps, mdeps = work / "cmake/_deps", work / "mlx-build/_deps"
    sources = [
        ("VoiceX", ROOT / "LICENSE"),
        (
            f"SGLang-Omni {OMNI} (modified for VoiceX streaming, prompts, GPU and window settings)",
            omni / "LICENSE",
        ),
        ("SGLang-Omni notices", omni / "sglang_omni_mlx/native/licenses/NOTICE"),
        ("MLX", work / "mlx-source/LICENSE"),
        ("metal-cpp", mdeps / "metal_cpp-src/LICENSE.txt"),
        ("fmt", mdeps / "fmt-src/LICENSE"),
        ("gguflib", mdeps / "gguflib-src/LICENSE"),
        ("civetweb", deps / "civetweb-src/LICENSE.md"),
        ("nlohmann/json", deps / "nlohmann_json-src/LICENSE.MIT"),
        ("PCRE2", deps / "pcre2-src/LICENCE"),
        ("yaml-cpp", deps / "yaml_cpp-src/LICENSE"),
    ]
    if tts:
        sources.extend([(f"Sonic {SONIC} (Bill Cox, 2010)", SONIC_DIR / "LICENSE")])
    else:
        sources.extend(
            (f"transcribe.cpp {p.parent.name}", p)
            for p in sorted((VAD / "licenses").rglob("LICENSE"))
        )
    p = OUT / "NOTICES.txt"
    p.write_text(
        "".join(f"\n--- {name} ---\n{path.read_text()}\n" for name, path in sources)
    )
    return p


def describe(p):
    with p.open("rb") as f:
        return dict(
            name=p.name,
            bytes=p.stat().st_size,
            sha256=hashlib.file_digest(f, "sha256").hexdigest(),
        )


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("omni", type=Path)
    parser.add_argument("work", type=Path)
    parser.add_argument("version")
    parser.add_argument(
        "--tts",
        type=Path,
        help="Parent of prepared 0.6b, 1.7b and speech_tokenizer directories",
    )
    args = parser.parse_args()
    global OUT
    if args.tts:
        OUT = ROOT / "target/qwen-tts/runtime"
    worker = "voicex-mlx-tts" if args.tts else "voicex-mlx-asr"
    omni, work = args.omni.resolve(), args.work.resolve()
    OUT.mkdir(exist_ok=True, parents=True)
    files = build(omni, work, worker, args.tts) + [notices(omni, work, args.tts)]
    archive = OUT / f"{worker}-{args.version}-macos-arm64.tar.gz"
    with tarfile.open(
        archive, "w:gz", format=tarfile.USTAR_FORMAT, compresslevel=6
    ) as tar:
        for path in files:
            h = tarfile.TarInfo(path.name)
            h.mode = 0o755 if path.name == worker else 0o644
            h.size = path.stat().st_size
            with path.open("rb") as f:
                tar.addfile(h, f)
    runtime = dict(
        version=args.version,
        archive=describe(archive),
        files=list(map(describe, files)),
    )
    (OUT / "runtime.json").write_text(json.dumps(runtime, indent=2) + "\n")
    print(archive, runtime["archive"])


if __name__ == "__main__":
    main()
