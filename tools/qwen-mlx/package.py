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
WORKER = "voicex-mlx-asr"


def patched(source, old, new):
    text = source.read_text()
    assert text.count(old) == 1, source
    (OUT / source.name).write_text(text.replace(old, new))


def build(omni, work):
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
    commands = subprocess.check_output(
        [work / "venv/bin/ninja", "-C", cmake, "-t", "commands", "qwen3_asr_server"],
        text=True,
    ).splitlines()
    cc = shlex.split(next(c for c in commands if c.endswith("/qwen3_asr_server.cpp")))
    flags = cc[: cc.index("-MD")] + ["-I" + str(HERE)]
    link = shlex.split(commands[-1])[2:-2]
    deps = [x for x in link[link.index("-o") + 2 :] if not x.startswith("-Wl,-rpath,")]
    mlx = Path(next(x for x in deps if x.endswith("/libmlx.dylib"))).parent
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

    def compile_object(path):
        obj = OUT / (path.stem + ".o")
        subprocess.run([*flags, "-o", obj, "-c", path], cwd=cmake, check=True)
        return obj

    with concurrent.futures.ThreadPoolExecutor(4) as pool:
        objs = list(
            pool.map(
                compile_object,
                [
                    HERE / "main.cpp",
                    OUT / "realtime.cpp",
                    OUT / "gpu_clock.cpp",
                    OUT / "qwen3_asr_model.cpp",
                ],
            )
        )
    libs = VAD / "macos-aarch64"
    subprocess.run(
        [
            *link[: next(i for i, x in enumerate(link) if x.endswith(".o"))],
            *objs,
            "-o",
            OUT / WORKER,
            "-Wl,-rpath,@loader_path",
            "-Wl,-dead_strip",
            *deps,
            libs / "libtranscribe.dylib",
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
    files = [OUT / WORKER, OUT / "libmlx.dylib"]
    for p in sorted(libs.glob("*.dylib")):
        files.append(Path(shutil.copyfile(p, OUT / p.name)))
    for p in files:
        if bytes(Path.home()) in p.read_bytes():
            raise ValueError(f"local path in {p.name}")
        subprocess.run(["codesign", "-f", "-s", "-", p], check=True)
        subprocess.run(["codesign", "--verify", p], check=True)
    return files + [mlx / "mlx.metallib", VAD / "silero-vad-v6.2-F32.gguf"]


def notices(omni, work):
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
    args = parser.parse_args()
    omni, work = args.omni.resolve(), args.work.resolve()
    OUT.mkdir(exist_ok=True, parents=True)
    files = build(omni, work) + [notices(omni, work)]
    archive = OUT / f"{WORKER}-{args.version}-macos-arm64.tar.gz"
    with tarfile.open(
        archive, "w:gz", format=tarfile.USTAR_FORMAT, compresslevel=6
    ) as tar:
        for path in files:
            h = tarfile.TarInfo(path.name)
            h.mode = 0o755 if path.name == WORKER else 0o644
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
