#!/usr/bin/env python3
"""Exercise file imports using disposable notebooks and the actual preview CLI.

Run with python3 tests/file_scenarios.py after a release build. Set NOTES_CLI
to select a different preview executable. Set STABLE_CLI to the text edition
to check that the two notebook formats stay separate.
Requires only Python 3.
"""
import base64
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile


HERE = Path(__file__).resolve().parent
CLI = os.getenv("NOTES_CLI") or next((p for p in (
    HERE / "notes", HERE.parent / "notes", HERE.parent / "target/release/notes"
) if p.is_file()), None)
CHUNK = 192 * 1024
MIB = 1024 * 1024


def check(condition, message):
    if not condition:
        raise AssertionError(message)


def run(db, *args, payload=None, reject=False, exe=CLI):
    # Each process opens the notebook afresh. The API cannot rely on any
    # earlier process, browser, open connection or source file still existing.
    result = subprocess.run(
        [exe, "--db", db, "--json", *map(str, args)],
        input=json.dumps(payload) if payload is not None else "",
        text=True, capture_output=True, timeout=20)
    label = payload["op"] if payload else args[0]
    if reject:
        check(result.returncode > 0 and result.stderr.strip() and not result.stdout,
              f"{label} should fail cleanly without returning data")
        return
    check(result.returncode == 0, f"{label} failed: {result.stderr}")
    return json.loads(result.stdout)


def file_op(db, op, reject=False, **fields):
    return run(db, "file-request", payload=dict(op=op, **fields), reject=reject)


def begin(db, size, **fields):
    return file_op(db, "begin", name="Kitchen leak.mp4", size=size,
                   mime="video/mp4", **fields)


def send(db, note, index, content, reject=False):
    return file_op(db, "chunk", id=note, index=index, reject=reject,
                   data=base64.b64encode(content).decode("ascii"))


def unavailable(db, note, expected):
    info = file_op(db, "status", id=note)
    check(info["status"] == expected and info["sha256"] is None, expected)
    file_op(db, "read", id=note, index=0, reject=True)
    run(db, "export", note, reject=True)
    check(not (db.parent / "exports" / info["filename"]).exists(),
          "incomplete bytes were published")


def verify(db, note, content):
    info = file_op(db, "status", id=note)
    check(info["status"] == "complete" and info["size"] == len(content),
          "completion metadata")
    check(info["sha256"] == hashlib.sha256(content).hexdigest(), "file digest")
    for index, offset in enumerate(range(0, len(content), CHUNK)):
        data = file_op(db, "read", id=note, index=index)["data"]
        check(base64.b64decode(data, validate=True) == content[offset:offset + CHUNK],
              f"chunk {index} changed")
    exported = Path(run(db, "export", note)["path"])
    check(exported == db.parent / "exports" / info["filename"], "export path")
    check(exported.read_bytes() == content, "export bytes")
    # Make any overwrite observable even if the re-export would be identical.
    exported.write_bytes(b"keep this independent copy")
    run(db, "export", note, reject=True)
    check(exported.read_bytes() == b"keep this independent copy", "export overwritten")


def check_heic(root):
    # The 512 x 360 receipt is synthetic. Never read the user's notebook.
    fixture = next(p for p in (HERE / "sample.heic", HERE / "tests/sample.heic") if p.is_file())
    content = fixture.read_bytes()
    db = root / "photo.sqlite3"
    for name, ext in [("Receipt.HEIC", "heic"), ("", "heif")]:
        photo = file_op(db, "begin", name=name, mime="image/" + ext, size=len(content))
        check(photo["filename"].endswith("." + ext), "wrong HEIF export suffix")
        send(db, photo["id"], 0, content)
        file_op(db, "finish", id=photo["id"])
        verify(db, photo["id"], content)
    print("PASS  Original HEIC and HEIF exports match the saved photo")
    desktop = next((p for p in (HERE / "softethos-files-portable", HERE.parent / "target/release/notes-desktop")
                    if p.is_file()), None)
    if sys.platform != "linux" or not desktop:
        print("SKIP  Build the Linux desktop for HEIC decoding")
        return

    def decode(data):
        return subprocess.run([desktop, "--heic-preview-worker"], input=data,
                              capture_output=True, timeout=20,
                              env=dict(os.environ, SOFTETHOS_FILES_DB=str(root / "unused.sqlite3")))

    result = decode(content)
    if result.returncode == 20 and not result.stdout:
        print("SKIP  HEIC preview needs libheif and an HEVC decoder. Export works.")
        return
    check(result.returncode == 0 and result.stdout.startswith(b"\xff\xd8")
          and result.stdout.endswith(b"\xff\xd9"), "expected a JPEG preview")
    for bad in (content[:60], b"renamed text", content + bytes(16 * MIB)):
        rejected = decode(bad)
        check(rejected.returncode > 0 and not rejected.stdout, "bad HEIC preview")
    check(not (root / "unused.sqlite3").exists(), "decoder opened a notebook")
    print("PASS  Native HEIC preview, malformed and over-limit rejection")


def scenarios(root):
    db = root / "working.sqlite3"
    parent = run(db, "add", "Investigate dishwasher leak")["id"]
    with closing(sqlite3.connect(db)) as conn:
        check(conn.execute("PRAGMA application_id").fetchone()[0] == 0x424E4650,
              "unexpected Files preview ID")
        check(conn.execute("PRAGMA user_version").fetchone()[0] == 6,
              "unexpected Files preview schema")
    # Synthetic 1 MiB file with distinguishable chunks, NULs and a short tail.
    content = b"".join(bytes([i]) * CHUNK for i in range(5)) + bytes(range(256)) * 256
    check(len(content) == MIB, "fixture size")
    file_op(db, "begin", name="too big", mime="", size=64 * MIB + 1, reject=True)
    file_op(db, "begin", name="../outside.mp4", size=1, reject=True)
    begin(db, 1, parent_id=999, reject=True)
    begin(db, 1, parent_id=parent, kind="about", reject=True)
    check(run(db, "stats")["total"] == 1, "rejected file left an entry")
    started = begin(db, len(content), parent_id=parent)
    note = started["id"]
    check(started["name"] == "Kitchen leak.mp4" and started["filename"] == f"note-{note:08}.mp4",
          "source label and generated filename")
    check(run(db, "show", note)["parent_id"] == parent, "wrong parent")
    check(run(db, "list")["total"] == 1, "entry leaked into the top-level list")
    match = run(db, "search", "kitchen")["items"][0]
    check(match["id"] == note and match["file_status"] == "pending"
          and match["parent_id"] == parent, "file missing during transfer")
    begin(db, 1, parent_id=note, reject=True)
    run(db, "add", "Nested", "--parent", note, reject=True)
    check(run(db, "stats") == dict(top_level=1, entries=1, total=2),
          "rejected grandchild affected the notebook")
    send(db, note, 1, content[:CHUNK], reject=True)
    send(db, note, 0, content[:17], reject=True)
    send(db, note, 0, content[:CHUNK])
    send(db, note, 0, content[:CHUNK], reject=True)
    file_op(db, "finish", id=note, reject=True)
    unavailable(db, note, "pending")

    # Two real writers, in separate processes. Text needn't wait for completion.
    with ThreadPoolExecutor(max_workers=2) as workers:
        future = workers.submit(send, db, note, 1, content[CHUNK:2 * CHUNK])
        follow = workers.submit(run, db, "add", "Call plumber", "--parent", parent)
        text = follow.result()
        check(text["id"] > note and text["parent_id"] == parent, "text entry during transfer")
        check(future.result()["received"] == 2 * CHUNK, "transfer progress")
    mid = root / "interrupted" / "snapshot.sqlite3"
    mid.parent.mkdir()
    run(db, "copy", mid)
    check(run(mid, "check")["ok"], "interrupted snapshot integrity")
    check(file_op(mid, "status", id=note)["received"] == 2 * CHUNK, "snapshot position")
    unavailable(mid, note, "pending")
    check(run(mid, "search", "plumber")["total"] == 1, "text absent from snapshot")
    print("PASS  Text entry during transfer, partial reads blocked, snapshot after two chunks")

    # Stop the interrupted copy. The independent live attempt can still finish.
    file_op(mid, "stop", id=note, reason="cancelled")
    unavailable(mid, note, "cancelled")
    send(mid, note, 2, content[2 * CHUNK:3 * CHUNK], reject=True)
    file_op(mid, "finish", id=note, reject=True)
    for offset in range(2 * CHUNK, len(content), CHUNK):
        send(db, note, offset // CHUNK, content[offset:offset + CHUNK])
    unavailable(db, note, "pending")  # All bytes present, no completion event yet.
    file_op(db, "finish", id=note)
    file_op(db, "stop", id=note, reason="cancelled", reject=True)
    verify(db, note, content)
    children = run(db, "show", parent)["children"]
    check([entry["id"] for entry in children] == [text["id"], note]
          and children[1]["file_status"] == "complete", "finished file and text should be siblings")
    human = subprocess.check_output([CLI, "--db", db, "show", str(parent)], encoding="utf-8", timeout=20)
    check("[file · complete]" in human, "missing file hint in parent view")
    backup = root / "complete" / "snapshot.sqlite3"
    backup.parent.mkdir()
    run(db, "copy", backup)
    verify(backup, note, content)
    unavailable(mid, note, "cancelled")
    print("PASS  Interrupted copy cancelled, original finished, verified backup and no overwrite")

    replacement = b"B" * CHUNK + b"new tail"
    old = begin(db, len(replacement), parent_id=parent)["id"]
    send(db, old, 0, b"A" * CHUNK)
    file_op(db, "stop", id=old, reason="failed")
    unavailable(db, old, "failed")
    before = run(db, "stats")
    begin(db, len(replacement), retry_of=old, reject=True)
    check(run(db, "stats") == before, "retry_of created an entry")
    new = begin(db, len(replacement), parent_id=parent)["id"]
    check(new != old and run(db, "show", new)["parent_id"] == parent
          and run(db, "show", old)["parent_id"] == parent, "separate attempts under one note")
    send(db, new, 0, replacement[:CHUNK])
    send(db, new, 1, replacement[CHUNK:])
    file_op(db, "finish", id=new)
    verify(db, new, replacement)
    unavailable(db, old, "failed")
    empty = file_op(db, "begin", name="", size=0, mime="text/plain", parent_id=None)
    check(run(db, "show", empty["id"])["parent_id"] is None, "unexpected file parent")
    check(empty["name"] == empty["filename"] == f"note-{empty['id']:08}.txt",
          "unnamed import did not receive a generated name")
    if empty["status"] == "pending":
        file_op(db, "finish", id=empty["id"])
    verify(db, empty["id"], b"")
    run(db, "add", "Empty file recorded", "--parent", empty["id"])
    check([n["id"] for n in run(db, "list")["items"]] == [empty["id"], parent],
          "expected one file and one text note at the top level")
    check(run(db, "check")["ok"], "final notebook integrity")
    print("PASS  Fresh entry after failure, separate bytes, default names, empty file and size limit")

    other = os.getenv("STABLE_CLI")
    if other:
        other_db = root / "other.bnotes"
        run(other_db, "add", "Original", exe=other)
        for path, wrong, correct in ((db, other, CLI), (other_db, CLI, other)):
            stats = run(path, "stats", exe=correct)
            run(path, "check", exe=wrong, reject=True)
            run(path, "add", "Wrong edition", exe=wrong, reject=True)
            check(run(path, "stats", exe=correct) == stats, "other edition wrote to the notebook")
            check(run(path, "check", exe=correct)["ok"], "other edition damaged the notebook")
        print("PASS  Files and Notes refuse each other's notebooks")
    else:
        print("SKIP  Set STABLE_CLI to test cross-edition refusal")



if __name__ == "__main__":
    if not CLI:
        raise SystemExit("Build the preview CLI first or set NOTES_CLI to its executable.")
    with tempfile.TemporaryDirectory(prefix="softethos-files-") as temp:
        scenarios(Path(temp).resolve())
        photo_root = Path(temp).resolve() / "heic"
        photo_root.mkdir()
        check_heic(photo_root)
    print("Removed all test notebooks and exports.")
