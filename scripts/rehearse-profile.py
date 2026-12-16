"""Offline cutover rehearsal. The installed profile is only read as ordinary files.

Use Python 3.12+ for 'capture SOURCE NEW_BACKUP' once, then 'check BACKUP'
on the originating machine with the Cargo dependencies cached. No desktop app,
sync worker, microphone or network provider is started. Keep the backup private.
"""
import argparse
from contextlib import closing
from datetime import UTC, datetime, timedelta
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import stat
import subprocess
import tempfile
import uuid

ROOT = Path(__file__).resolve().parents[1]
DB = "voicex.db"


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def inventory(root):
    files = {}
    # Unlike rglob, iterdir fails on unreadable directories.
    pending = list(root.iterdir())
    while pending:
        path = pending.pop()
        info = path.lstat()
        require(not stat.S_ISLNK(info.st_mode) and not path.is_junction(), "Linked profile entry")
        if stat.S_ISDIR(info.st_mode):
            pending.extend(path.iterdir())
            continue
        require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1, "Non-private profile file")
        key = path.relative_to(root).as_posix()
        # SQLite rebuilds this transient WAL index when it opens the restored copy.
        if key != DB + "-shm":
            files[key] = (info.st_size, info.st_mtime_ns, info.st_ino)
    require(DB in files and DB + "-journal" not in files, "Missing DB or active rollback journal")
    return files


def hashes(root):
    return {name: digest(root / name) for name in inventory(root)}


def capture(source, backup):
    source = source.resolve(strict=True)
    backup = backup.resolve()
    require(not backup.is_relative_to(source), "Backup cannot be inside the profile")
    before = inventory(source)
    backup.mkdir(mode=0o700, parents=True, exist_ok=False)
    data = backup / "data"
    data.mkdir()
    for name in before:
        dst = data / name
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source / name, dst)
    # The DB, WAL, audio and sidecars must have stayed together throughout the copy.
    files = hashes(data)
    require(files == hashes(source) and before == inventory(source),
            "Source changed during capture. Keep this incomplete copy out of use and retry.")
    (backup / "manifest.json").write_text(
        json.dumps({"source": str(source), "files": files}), encoding="utf-8")
    print("Captured", len(files), "files,", sum(v[0] for v in before.values()), "bytes")


def check_database(root):
    with closing(sqlite3.connect(root / DB)) as db:
        require(db.execute("PRAGMA integrity_check").fetchall() == [("ok",)], "Invalid SQLite database")
        require(not db.execute("PRAGMA foreign_key_check").fetchone(), "Broken foreign keys")


def restore(backup, root):
    manifest = json.loads((backup / "manifest.json").read_text(encoding="utf-8"))
    data = backup / "data"
    require(not data.is_symlink() and not data.is_junction() and not any(root.iterdir()),
            "Expected an ordinary backup and an empty restore directory")
    require(hashes(data) == manifest["files"], "Backup verification failed")
    shutil.copytree(data, root, dirs_exist_ok=True)
    require(hashes(root) == manifest["files"], "Restore verification failed")
    check_database(root)
    print("Restored and verified all files, SQLite integrity and foreign keys")
    return Path(manifest["source"])


PATHS = [("history_record", "audio_path"), ("sync_pending_audio_deletes", "path")]


def relocate(root, source):
    """Rebase both live audio and deferred deletion paths, before opening either client."""
    def plain(path):
        return Path(str(path).removeprefix("\\\\?\\"))

    with closing(sqlite3.connect(root / DB)) as db, db:
        for table, col in PATHS:
            values = db.execute(f"SELECT DISTINCT {col} FROM {table} WHERE {col} IS NOT NULL")
            paths = []
            for (value,) in values.fetchall():
                original = plain(value)
                require(original.is_absolute() and original.parent == plain(source / "recordings")
                        and original.name not in ("", ".", ".."), "Foreign recording path")
                restored = root / "recordings" / original.name
                if table == "history_record":
                    require(restored.is_file(), "Missing referenced audio")
                paths.append((str(restored), value))
            if table == "history_record":
                print("Verified", len(paths), "distinct referenced recordings")
            db.executemany(f"UPDATE {table} SET {col}=? WHERE {col}=?", paths)
        row = db.execute("""SELECT id, audio_path FROM history_record
            WHERE audio_path IS NOT NULL AND error_code=0 AND has_edit_conflict=0 AND edited_text IS NULL
            AND source_device_id=(SELECT value FROM user_config WHERE key='sync_device_id')
            AND NOT EXISTS (SELECT 1 FROM sync_outbox_ops WHERE record_id=history_record.id)
            ORDER BY timestamp DESC, id LIMIT 1""").fetchone()
        require(row and Path(row[1]).is_file(), "No local recording for the edit/delete exercise")
        (root / "subject").write_text(row[0], encoding="utf-8")
        return row[0], Path(row[1])


# Only records deliberately changed by an exercise may differ. Compare all
# other rows, including statistics, credentials, sync cursors and pending work.
RECORD_KEYS = {
    "history_record": "id", "post_edit_record": "source_id", "post_edit_deleted": "id",
    "history_edit_versions": "record_id", "history_tombstones": "record_id",
    "sync_outbox_ops": "record_id",
}


def snapshot(root, changed=(), advance_clock=False):
    with closing(sqlite3.connect(root / DB)) as db:
        for table, col in PATHS:
            for (value,) in db.execute(f"SELECT {col} FROM {table} WHERE {col} IS NOT NULL"):
                p = Path(value)
                require(p.parent == root / "recordings" and p.name != "..", "Path left restore")
        config = dict(db.execute("SELECT key, value FROM user_config"))
        config["app_settings"] = json.loads(config["app_settings"])
        tables = {}
        for (table,) in db.execute("SELECT name FROM sqlite_master WHERE type='table'"):
            if table.startswith("sqlite_") or table == "user_config":
                continue
            require(table.isidentifier(), "Unexpected table name")
            rows = db.execute(f'SELECT * FROM "{table}"')
            # Compare values in memory without exposing any row in reports.
            columns = [c[0] for c in rows.description]
            key = columns.index(RECORD_KEYS[table]) if changed and table in RECORD_KEYS else None
            items = []
            for row in rows:
                if key is not None and row[key] in changed:
                    continue
                if advance_clock and table == "sync_spaces":
                    row = tuple(v for k, v in zip(columns, row) if k not in ("last_hlc", "updated_at"))
                items.append(hashlib.sha256(repr(row).encode()).digest())
            items.sort()
            tables[table] = (len(items), hashlib.sha256(b''.join(items)).digest())
        files = {p: d for p, d in hashes(root).items()
                 if p not in (DB, DB + "-wal", "fixture", "subject")}
        return config, tables, files


def run_client(clients, root, client, action):
    test = {"gpui": "shell::settings_tests::restored_profile",
            "legacy": "rehearsal::restored_profile"}[client]
    token = uuid.uuid4().hex
    (root / "fixture").write_text(token, encoding="utf-8")
    env = dict(os.environ, VX_FIXTURE=token, VX_ACTION=action, HOME=str(root),
               APPDATA=str(root), LOCALAPPDATA=str(root), RUST_BACKTRACE="0", RUST_LOG="off")
    # Only consume fixed status markers. Rust assertion diagnostics can contain private data.
    result = subprocess.run([clients[client], "--ignored", "--exact", test, "--nocapture"],
                            env=env, cwd=root, capture_output=True, timeout=90)
    require(result.returncode == 0 and b"1 passed" in result.stdout, f"{client} {action} failed")
    print("PASS", client, action, flush=True)
    return result.stdout


def settings_roundtrip(root, run, first, second):
    baseline = snapshot(root)
    config, tables, files = baseline
    app = config["app_settings"]
    print("Settings", len(app), "history", tables["history_record"][0],
          "Opus files", sum(p.endswith(".opus") for p in files))
    for client in (first, second):
        if client == "gpui":
            output = run(client, "inspect")
            models = next(line.removeprefix(b"profile-models=") for line in output.splitlines()
                          if line.startswith(b"profile-models="))
            require(models.isdigit(), "Missing model inventory")
            print("Installed models", int(models))
            require(snapshot(root) == baseline, "Startup inspection changed profile contents")
            # Both keys live outside the shared settings document.
            run(client, "recordings")
            config.update(lab_save_recordings="1", hud_visual_style="classic")
            require(snapshot(root) == baseline, "Unexpected change saving GPUI preferences")
        run(client, "toggle")
        app["hudTransparent"] = not app["hudTransparent"]
        require(snapshot(root) == baseline, "Unexpected change during settings round trip")
    run(first, "read")
    require(snapshot(root) == baseline, "Reopening changed the profile")
    return config


def history_roundtrip(root, run, first, second, record, audio, config):
    baseline = snapshot(root, {record}, advance_clock=True)
    with closing(sqlite3.connect(root / DB)) as db:
        scope = db.execute("SELECT scope_history, scope_edits FROM sync_spaces WHERE is_active=1").fetchone()
        require(scope == (1, 1), "Rehearsal needs a paired profile with history and edits enabled")
    for writer, reader, action, domain in [(first, second, "edit", "edits"),
                                            (second, first, "delete", "history")]:
        run(writer, action)
        written = snapshot(root)
        run(reader, "edited" if action == "edit" else "deleted")
        require(snapshot(root) == written, "Second client changed the first client's write")
        if action == "delete":
            baseline[2].pop(audio.relative_to(root).as_posix())
        require(snapshot(root, {record}, advance_clock=True) == baseline,
                "Unrelated row, setting, statistic or file changed")
        with closing(sqlite3.connect(root / DB)) as db:
            ops = db.execute("""SELECT domain, op_type, attempt_count FROM sync_outbox_ops
                WHERE record_id=?""", (record,)).fetchall()
            require(ops == [(domain, "history." + action, 0)], "Unexpected offline outbox")
            if action == "edit":
                mode = json.loads(config.get("post_edit_settings", "{}")).get("mode")
                manual = db.execute("SELECT manual FROM post_edit_record WHERE source_id=?", (record,)).fetchall()
                if mode == "records":
                    require(manual == [(1,)], "Missing manual comparison")
                require(db.execute("""SELECT 1 FROM history_edit_versions
                    WHERE record_id=? AND final_text='rehearsal'""", (record,)).fetchone(),
                    "Missing edit version")
            else:
                require(db.execute("SELECT 1 FROM history_tombstones WHERE record_id=?", (record,)).fetchone(),
                        "Missing history tombstone")
                for table in ("history_edit_versions", "post_edit_record"):
                    require(not db.execute(f"SELECT 1 FROM {table} WHERE {RECORD_KEYS[table]}=?",
                                           (record,)).fetchone(), "Orphaned edit")


def retention(root, run, first, second, settings):
    audio_days, text_days = settings["audioRetentionDays"], settings["textRetentionDays"]
    require(0 < audio_days < text_days, "Need separate audio and text expiry periods")
    now = datetime.now(UTC)
    audio_limit = (now - timedelta(days=audio_days)).isoformat()
    text_limit = (now - timedelta(days=text_days)).isoformat()
    with closing(sqlite3.connect(root / DB)) as db, db:
        # Exercise both deadlines without waiting or changing the machine clock.
        examples = db.execute("""SELECT id FROM history_record WHERE error_code=0
            AND audio_path IS NOT NULL AND timestamp>? ORDER BY timestamp DESC LIMIT 2""",
            (audio_limit,)).fetchall()
        require(len(examples) == 2, "Need two recent recordings")
        for (record,), days in zip(examples, (audio_days, text_days)):
            db.execute("UPDATE history_record SET timestamp=? WHERE id=?",
                       ((now - timedelta(days=days, hours=12)).isoformat(), record))
        # Ordinary records can also age past the thresholds between backup and replay.
        due = db.execute("""SELECT id, audio_path, timestamp < ? OR error_code != 0
            FROM history_record WHERE timestamp < ? OR (timestamp < ? AND audio_path IS NOT NULL)""",
            (text_limit, text_limit, audio_limit)).fetchall()
    changed = {row[0] for row in due}
    expected = snapshot(root, changed)
    for _, path, _ in due:
        if path:
            expected[2].pop(Path(path).relative_to(root).as_posix())
    run(first, "retention")
    require(snapshot(root, changed) == expected, "Unexpected changes during retention")
    with closing(sqlite3.connect(root / DB)) as db:
        for record, _, purge in due:
            row = db.execute("SELECT audio_path FROM history_record WHERE id=?", (record,)).fetchone()
            require(row == (None if purge else (None,)), "Wrong audio or text retention")
            require(not db.execute("SELECT 1 FROM sync_outbox_ops WHERE record_id=?", (record,)).fetchone(),
                    "Local expiry queued a sync operation")
    cleaned = snapshot(root)
    run(second, "retention")
    require(snapshot(root) == cleaned, "Repeated retention changed the profile")
    check_database(root)
    print("PASS retention, two simulated deadlines and", len(due) - 2, "naturally expired rows")


def test_binary(cwd, *args):
    command = ["cargo", "test", "--locked", "--offline", "--no-run",
               "--message-format=json-render-diagnostics", *args]
    output = subprocess.check_output(command, cwd=cwd, text=True, encoding="utf-8")
    binaries = [m["executable"] for m in map(json.loads, output.splitlines())
                if m.get("executable") and m["profile"]["test"]]
    require(len(binaries) == 1, "Expected one rehearsal test binary")
    return binaries[0]


def build_clients():
    # Keep the last Tauri release and its dependency graph separate from the workspace.
    revision = "47252272f501f549c1d3b7db977f2d2ff0d259db"  # v0.23.1
    metadata = subprocess.check_output(
        ["cargo", "metadata", "--locked", "--offline", "--no-deps", "--format-version", "1"],
        cwd=ROOT)
    legacy_target = Path(json.loads(metadata)["target_directory"]) / "legacy"
    with tempfile.TemporaryDirectory(prefix="vx-legacy-") as tmp:
        work = Path(tmp)
        archive = work / "legacy.tar"
        subprocess.run(["git", "archive", "--format=tar", "--output", archive, revision,
                        "src-tauri", "src/shared", "sync-protocol", "THIRD_PARTY_LICENSES",
                        ".cargo"], cwd=ROOT, check=True)
        subprocess.run(["tar", "-xf", archive], cwd=work, check=True)
        src = work / "src-tauri/src"
        shutil.copytree(ROOT / "scripts/profile-rehearsal", src / "rehearsal")
        with (src / "lib.rs").open("a", encoding="utf-8") as lib:
            lib.write("\n#[cfg(test)] mod rehearsal;\n")
        for name, adapter in [("database", "database"), ("history_search", "readers")]:
            with (src / "storage" / f"{name}.rs").open("a", encoding="utf-8") as file:
                file.write(f'\ninclude!("../rehearsal/{adapter}.rs");\n')
        legacy = test_binary(work, "--manifest-path", "src-tauri/Cargo.toml",
                             "--target-dir", legacy_target, "--lib")
    gpui = test_binary(ROOT, "-p", "voicex-gpui", "--bin", "voicex-gpui",
                       "--features", "settings-ui-tests")
    return {"legacy": legacy, "gpui": gpui}


def check(backup):
    clients = build_clients()
    for first, second in [("legacy", "gpui"), ("gpui", "legacy")]:
        print(first, "->", second, "->", first)
        with tempfile.TemporaryDirectory(prefix="vx11-") as tmp:
            root = Path(tmp).resolve()
            source = restore(backup, root)
            record, audio = relocate(root, source)

            def run(client, action):
                return run_client(clients, root, client, action)

            config = settings_roundtrip(root, run, first, second)
            history_roundtrip(root, run, first, second, record, audio, config)
            retention(root, run, first, second, config["app_settings"])
    manifest = json.loads((backup / "manifest.json").read_text(encoding="utf-8"))
    require(hashes(backup / "data") == manifest["files"], "Backup changed")
    print("PASS offline round trips, backup unchanged")


def main():
    os.umask(0o077)
    args = argparse.ArgumentParser(description=__doc__)
    commands = args.add_subparsers(dest="command", required=True)
    save = commands.add_parser("capture")
    save.add_argument("source", type=Path)
    save.add_argument("backup", type=Path)
    commands.add_parser("check").add_argument("backup", type=Path)
    options = args.parse_args()
    if options.command == "capture":
        capture(options.source, options.backup)
    else:
        check(options.backup)


if __name__ == "__main__":
    main()
