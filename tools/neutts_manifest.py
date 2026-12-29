"""Generate byte ranges for a pinned NeuTTS wheel. Does not import or install it."""

import argparse
import hashlib
import json
import struct
import zipfile
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1] / "assets/config/reading"


def descriptor(name, data):
    return {"name": name, "bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}


def generate(wheel, url, expected, library, version):
    raw = wheel.read_bytes()
    if hashlib.sha256(raw).hexdigest() != expected:
        raise ValueError(f"{wheel} does not match the PyPI SHA-256")
    source = zipfile.ZipFile(wheel)
    entries = source.namelist()
    licenses = f"neutts-{version}.dist-info/licenses/"

    def block(name, paths):
        members = []
        for path, dest in paths:
            info = source.getinfo(path)
            pos = info.header_offset
            offset = pos + 30 + sum(struct.unpack_from("<HH", raw, pos + 26))
            end = offset + info.compress_size
            data = source.read(info)
            if info.compress_type != zipfile.ZIP_DEFLATED or zlib.decompress(raw[offset:end], -15) != data:
                raise ValueError(f"Unexpected compression for {path}")
            members.append((offset, end, descriptor(dest, data)))
        start = min(m[0] for m in members)
        end = max(m[1] for m in members)
        if end - start - sum(b - a for a, b, _ in members) > 4096:
            raise ValueError(f"{name} is not contiguous in this wheel")
        return {
            **descriptor(name, raw[start:end]),
            "start": start,
            "members": [{"offset": pos - start, **item} for pos, _, item in members],
        }

    def single(path, name):
        return block(name + ".deflate", [("neutts/" + path, name)])

    return {
        "version": version,
        "url": url,
        "bytes": len(raw),
        "runtime": [
            single(library, library),
            block("licenses.pack", [(p, "licenses/" + p[len(licenses):]) for p in entries
                                    if p.startswith(licenses) and not p.endswith("/")]),
            single("voices/VOICES.md", "VOICES.md"),
            single("voices/voices.json", "voices.json"),
        ],
        "words": block("words.pack", [(p, p.removeprefix("neutts/neutts-data/"))
                                       for p in entries if p.endswith("/acronyms.txt")]),
        "chinese": single("neutts-data/zh_g2p.bin", "zh_g2p.bin"),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("platform", choices=["windows-x64", "macos-arm64"])
    parser.add_argument("wheel", type=Path)
    parser.add_argument("url")
    parser.add_argument("sha256")
    args = parser.parse_args()
    lib = "neutts.dll" if args.platform == "windows-x64" else "libneutts.dylib"
    version = json.loads((ROOT / "neutts.json").read_text(encoding="utf8"))["engine"]["version"]
    metadata = generate(args.wheel, args.url, args.sha256, lib, version)
    output = ROOT / f"neutts-{args.platform}.json"
    output.write_text(json.dumps(metadata, indent=2) + "\n", encoding="utf8")


if __name__ == "__main__":
    main()
