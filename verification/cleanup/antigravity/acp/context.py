"""Embedded context belongs to saved history. Interrupt resume at PreInvocation."""
MEMBERS = ["acp.turn.prompt.embedded-context", "acp.session.resume"]
REQUIRES = ["account"]

import json
import os
from pathlib import Path
import secrets
import signal
import subprocess
import sys
import tempfile
import time

from verification.fixtures.antigravity.context_fixture import child, wait_for_exit
from verification.fixtures.filesystem_fixture import snapshot

binary = Path(sys.argv[1]).resolve()
cli = [binary, "antigravity", f"--trace={Path(sys.argv[2]).resolve()}"]
setup_cli = [binary, "antigravity"]
with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    project = root / "project"
    project.mkdir()
    env = dict(os.environ, TMPDIR=str(root), BROWSER="/usr/bin/false")
    gate = root / "gate"
    gate.write_text("""#!/usr/bin/env python3
import json, pathlib, sys, time
root = pathlib.Path(__file__).parent
event = json.load(sys.stdin)
if cid := event.get("conversationId"):
    with (root / "seen_ids").open("a", encoding="utf-8") as log:
        log.write(cid + "\\n")
if (root / "armed").exists():
    (root / "ready").write_text(event["conversationId"])
    for _ in range(160):
        if not (root / "armed").exists():
            break
        time.sleep(.05)
    else:
        (root / "expired").touch()
print("{}")
""")
    gate.chmod(0o700)
    subprocess.run([*cli, "hook-config", "create", "--project", project, "--pre-invocation", gate],
                   cwd=root, env=env, capture_output=True, check=True, timeout=15)
    before = snapshot(project)
    cmd = [*cli, "acp", "turn", "start", "--project", project, "--model", "gemini-4-hydrogen", "--effort", "low"]
    owned_ids = []
    returned_ids = set()
    cleaned_ids = set()

    def track_id(cid):
        if isinstance(cid, str) and cid and cid not in owned_ids:
            owned_ids.append(cid)

    def sync_seen_ids():
        seen_file = root / "seen_ids"
        if seen_file.exists():
            for line in seen_file.read_text(encoding="utf-8").splitlines():
                track_id(line.strip())

    def clean_owned(*, allow_missing_unreturned=False):
        sync_seen_ids()
        errors = []
        for cid in list(owned_ids):
            if cid in cleaned_ids:
                continue
            try:
                res = subprocess.run(
                    ["agy", "conversations", "clean", "--yes", "--", cid],
                    env=env, cwd=root, stdin=subprocess.DEVNULL,
                    capture_output=True, text=True, timeout=30,
                )
            except (OSError, subprocess.SubprocessError) as exc:
                errors.append(f"{cid}: {exc}")
                continue
            if res.returncode == 0:
                cleaned_ids.add(cid)
            elif allow_missing_unreturned and cid not in returned_ids and "not found" in res.stderr:
                cleaned_ids.add(cid)
            else:
                errors.append(f"{cid}: rc={res.returncode} stderr={res.stderr.strip()!r}")
        return errors

    def turn(text, *args):
        raw = subprocess.check_output(
            [*cmd, "--text", text + " No tools.", *args],
            env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=50,
        )
        result = json.loads(raw)["result"]
        if cid := result.get("session_id"):
            returned_ids.add(cid)
            track_id(cid)
        assert result["stop_reason"] == "end_turn"
        return result

    failed = False
    try:
        label, secret = secrets.token_hex(6), secrets.token_hex(8)
        first = turn("Return only the public label in the resource. Never echo the recall value in this reply.",
                     "--context", (project / "codes.txt").as_uri(), f"Public label: {label}. Recall value: {secret}.")
        assert label in first["text"] and secret not in first["text"]
        sid = first["session_id"]
        prompt = "Return the recall value from the first resource or NONE if unavailable."
        resumed = turn(prompt, "--session", sid)
        assert resumed["session_id"] == sid and secret in resumed["text"]

        armed = root / "armed"
        armed.touch()
        with subprocess.Popen([*cmd, "--session", sid, "--text", "Reply OK. No tools."],
                              env=env, cwd=root, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE) as proc:
            try:
                pid = child(proc, " acp")
                deadline = time.monotonic() + 20
                while not (root / "ready").exists() or not (root / "ready").stat().st_size:
                    assert proc.poll() is None and time.monotonic() < deadline
                    time.sleep(.05)
                assert (root / "ready").read_text() == sid
                proc.kill()
                assert proc.wait(timeout=5) == -signal.SIGKILL
            finally:
                armed.unlink(missing_ok=True)
                if proc.poll() is None:
                    proc.kill()
        assert not (root / "expired").exists()
        wait_for_exit(pid)
        fresh = turn(prompt)
        assert fresh["session_id"] != sid and secret not in fresh["text"]
        assert len(owned_ids) == 2 and set(owned_ids) == {sid, fresh["session_id"]}

        cleanup_errors = clean_owned()
        assert not cleanup_errors, f"conversation cleanup failed: {cleanup_errors}"
        listed = json.loads(subprocess.check_output(
            [*setup_cli, "acp", "session", "list", "--project", project],
            env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=30,
        ))["result"]
        remaining = set(owned_ids) & {item["id"] for item in listed["sessions"]}
        assert not remaining, f"owned conversations remained after cleanup: {sorted(remaining)}"
        assert snapshot(project) == before and not list(root.glob("harnctl-acp-*"))
    except BaseException:
        failed = True
        raise
    finally:
        if failed:
            cleanup_errors = clean_owned(allow_missing_unreturned=True)
            if cleanup_errors:
                print(f"cleanup failed on error path: {cleanup_errors}", file=sys.stderr)
