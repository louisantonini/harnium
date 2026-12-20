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

from context_fixture import child, wait_for_exit
from filesystem_fixture import snapshot

cli = [Path(sys.argv[1]).resolve(), "antigravity", f"--trace={Path(sys.argv[2]).resolve()}"]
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

    def turn(text, *args):
        raw = subprocess.check_output([*cmd, "--text", text + " No tools.", *args], env=env, cwd=root, timeout=50)
        result = json.loads(raw)["result"]
        assert result["stop_reason"] == "end_turn"
        return result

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
    assert snapshot(project) == before and not list(root.glob("harnctl-acp-*"))
