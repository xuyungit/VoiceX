"""Run opt-in desktop probes in a temporary profile on an unlocked test desktop."""
import argparse
from contextlib import contextmanager
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
MAC = sys.platform == "darwin"
EXE = "Contents/MacOS/voicex-gpui" if MAC else "voicex-gpui.exe"
TRANSLATED = "Meet me at the library."


def lab_app():
    metadata = subprocess.check_output(
        ["cargo", "metadata", "--locked", "--offline", "--no-deps", "--format-version", "1"], cwd=ROOT)
    target = Path(json.loads(metadata)["target_directory"])
    return target / ("VoiceX Lab.app" if MAC else "VoiceX Lab")


def stage_speech(app, home):
    """Only a throwaway Lab copy may receive recognition weights."""
    model = Path(os.environ["LAB_MODEL"]).resolve(strict=True)
    spec, = json.loads((ROOT / "assets/config/asr/transcribe_cpp.json").read_bytes())["models"][0]["files"]
    copy = home / app.name
    shutil.copytree(app, copy)
    runtime = copy / ("Contents/Resources/transcribe-cpp" if MAC else "transcribe-cpp")
    path = runtime / spec["name"]
    shutil.copyfile(model, path)
    with path.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != spec["sha256"]:
            raise ValueError("LAB_MODEL does not match the default transcribe.cpp model")
    if MAC:
        subprocess.run(["codesign", "--force", "--sign", os.getenv("LAB_SIGN_IDENTITY", "-"),
                        "--timestamp=none", copy], check=True)
    return copy


def trace(home, pid):
    base = home / "Library/Application Support" if MAC else home
    directory = base / "com.voicex.gpui-lab"
    path, = directory.glob(f"trace-*-{pid}.tsv")
    return [line.split("\t", 2) for line in path.read_text(encoding="utf-8").splitlines()]


def expect(rows, epoch, pattern):
    for stamp, session, event in rows:
        if session == str(epoch) and re.match(pattern, event):
            return int(stamp), event
    raise AssertionError(f"Missing or out of order: {epoch} {pattern}")


def check_hud(events):
    if not MAC:
        placements = [dict(pair.split("=") for pair in event.split()[1:])
                      for _, _, event in events if event.startswith("placement ")]
        assert len(placements) >= 5
        for placement in placements:
            assert placement["viewport"] == placement["client"]
            w, h = map(float, placement["viewport"].split("x"))
            assert w > 0 and abs(h - 152) * float(placement["scale"]) <= 1
    rows = iter(events)
    for epoch, style in enumerate(["Classic", "Classic", "Enhanced", "Enhanced"], 1):
        expect(rows, epoch, "shown visible=true .*active=false")
        expect(rows, epoch, f"render 1 {style} PushToTalk$")
        _, paint = expect(rows, epoch, "paint ")
        width, height = paint.split()[4:6]
        assert width == height
        if MAC:
            visible = r"hud_space .*shown=true active_space=true exposed=true frames=[1-9]\d* key=false$"
            _, first = expect(rows, epoch, visible)
            if epoch % 2 == 0:
                expect(rows, epoch, "hud_replaced resume=true$")
                _, second = expect(rows, epoch, visible)
                assert first.split()[1] != second.split()[1]
        if epoch % 2:
            expect(rows, epoch, "session_error$")
            expect(rows, epoch, "render .* Error$")
            expect(rows, epoch, "paint ")
        else:
            assert not any(s == str(epoch) and e.endswith(" Error") for _, s, e in events)
        expect(rows, epoch, "hud_clear$")
        expect(rows, epoch, "hidden visible=false ")
    expect(rows, 0, "exit$")


@contextmanager
def fixture(home, reply, fail):
    requests = []

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            requests.append((self.path, self.headers.get("Authorization"), body["messages"]))
            (home / "switch").touch()
            time.sleep(.85)
            self.send_response(401 if fail else 200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            data = {"error": "test-only-error"} if fail else {"choices": [{"message": {"content": reply}}]}
            self.wfile.write(json.dumps(data).encode())

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        worker = threading.Thread(target=server.serve_forever)
        worker.start()
        try:
            yield str(server.server_port), requests
        finally:
            server.shutdown()
            worker.join()


@contextmanager
def editors(home, env, newer):
    editor = home / "editor"
    subprocess.run(["swiftc", HERE / "InputProbe.swift", "-o", editor], check=True)
    children = []
    try:
        for mode, ready in [("copy" if newer else "receiver", "ready"), ("source", "source-ready")]:
            children.append(subprocess.Popen([editor, mode, home, "synthetic_translation"], env=env))
            for _ in range(100):
                if (home / ready).exists():
                    break
                time.sleep(.04)
            else:
                raise TimeoutError(ready)
        env["LAB_EDITOR_PID"] = str(children[0].pid)
        yield children[1].pid
        (home / "decided").touch()
        for child in children:
            if child.wait(timeout=10):
                raise RuntimeError("Editor failed")
    finally:
        for child in children:
            if child.poll() is None:
                child.kill()
                child.wait()


def launch(app, home, env, *flags):
    with subprocess.Popen([app / EXE, "--hidden", *flags], env=env) as child:
        try:
            if child.wait(timeout=70):
                raise RuntimeError("Lab probe failed")
        except BaseException:
            child.kill()
            raise
    return trace(home, child.pid)


def check_translation(events, source, receiver, args):
    rows = iter(events)
    for step in [rf"target Some\(\({source}, 0\)\)", "hands_free", "translate_en", "asr_result",
                 "correction_started", "correction_preview", "render .* Correcting", "correction_done",
                 "input_stage queue", "input_stage resolve", "input_stage clipboard_backup",
                 "input_stage clipboard_write", "input_stage clipboard_verify",
                 *(["input_stage focus_away", "input_stage focus_settle"] if args.bridge else []),
                 "input_native_start", "input_native_end", "input_result posted",
                 rf"input_target Some\({receiver}\)", "input_sent", "dictation_saved",
                 "history_mode translate_en_hands_free"]:
        if not any(re.fullmatch(step, event) for _, _, event in rows):
            raise AssertionError(f"Missing or out of order: {step}")
    stamps = {event: int(t) for t, _, event in events}
    assert ("input_stage focus_acquire" in stamps) == args.bridge
    if args.bridge:
        assert stamps["input_stage clipboard_write"] - stamps["input_stage clipboard_backup"] >= 330000
    restored = "restore_superseded" if args.new_copy else "restored"
    delay = stamps[f"input_stage {restored}"] - stamps["input_native_end"]
    assert delay >= (3000000 if args.bridge else 900000)


def run_case(args, app, home, translate, fail):
    env = dict(os.environ, HOME=str(home), LOCALAPPDATA=str(home), VOICEX_TRACE_FRAMES="1")
    if args.mode == "hud":
        check_hud(launch(app, home, env, "--hud-retry-test"))
        return
    original = env["LAB_EXPECT"]
    assert original and Path(env["LAB_SPEECH"]).is_file()
    if args.mode == "input":
        env["LAB_APP"] = str(app)
        flags = [flag for flag, use in [("--tap", args.tap), ("--new-copy", args.new_copy)] if use]
        subprocess.run(["bash", HERE / "test-input-mac.sh", *flags], env=env, check=True)
        return
    reply = TRANSLATED if translate else "已经整理好的合成测试结果。"
    with fixture(home, reply, fail) as (port, requests):
        env["LAB_TEST_POLISH_PORT"] = port
        if fail:
            env.pop("LAB_EXPECT_ORIGINAL", None)
        else:
            env.update(LAB_EXPECT=reply, LAB_EXPECT_ORIGINAL=original)
        if args.mode == "translation":
            env.pop("LAB_TEST_RDP", None)
            if args.bridge:
                env["LAB_TEST_RDP"] = "1"
            with editors(home, env, args.new_copy) as source:
                events = launch(app, home, env, "--input-test", "--double-tap-test")
            check_translation(events, source, env["LAB_EDITOR_PID"], args)
        else:
            flags = ["--dictation-test"]
            if translate:
                flags.append("--double-tap-test")
            events = launch(app, home, env, *flags)
            rows = iter(events)
            if translate:
                expect(rows, 1, "hands_free$")
                expect(rows, 1, "translate_en$")
            expect(rows, 1, "asr_result$")
            start, _ = expect(rows, 1, "correction_started$")
            preview, _ = expect(rows, 1, "correction_preview$")
            assert preview - start >= 145000
            if not args.events_only:
                expect(rows, 1, "render .* Correcting$")
            expect(rows, 1, "correction_failed$" if fail else "correction_done$")
            expect(rows, 1, "dictation_saved$")
            assert all(e != "input_sent" for _, _, e in events)
    (path, auth, messages), = requests
    assert path == "/v1/chat/completions" and auth == "Bearer test-only"
    assert original in messages[-1]["content"]
    labels = [e for _, _, e in events]
    if translate:
        assert messages[0]["content"] == "Translate fixture"
        assert "history_mode translate_en_hands_free" in labels
    assert labels.count("ui_submit") == labels.count("dictation_saved") == 1
    assert not any(word in e for e in labels for word in
                   [original, reply, "test-only", "device rate", "exclusive_hotkey true",
                    "original synthetic clipboard", "newer synthetic copy"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest="mode", required=True)
    modes.add_parser("hud")
    modes.add_parser("polish").add_argument("--events-only", action="store_true")
    if MAC:
        for mode, flag in [("translation", "--bridge"), ("input", "--tap")]:
            sub = modes.add_parser(mode)
            sub.add_argument(flag, action="store_true")
            sub.add_argument("--new-copy", action="store_true")
    args = parser.parse_args()
    app = lab_app()
    with tempfile.TemporaryDirectory() as tmp:
        if args.mode != "hud":
            app = stage_speech(app, Path(tmp))
        for translate in ([False, True] if args.mode == "polish" else [args.mode == "translation"]):
            for fail in ([False, True] if args.mode == "polish" else [False]):
                with tempfile.TemporaryDirectory(dir=tmp) as home:
                    run_case(args, app, Path(home), translate, fail)
                    print("PASS", args.mode, "translate" if translate else "", "HTTP 401" if fail else "")


if __name__ == "__main__":
    main()
