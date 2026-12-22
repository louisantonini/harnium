"""Resuming a conversation on a second connection leaves cancellation scoped to its sender."""

MEMBERS = ["acp.session.resume"]
REQUIRES = ["account"]

import json
import os
from pathlib import Path
import secrets
import select
import subprocess
import sys
import tempfile
import time

cli = [Path(sys.argv[1]).resolve(), "antigravity", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]
env = dict(os.environ, BROWSER="/usr/bin/false")


def rpc(peer, method, params, request_id=None):
    message = dict(jsonrpc="2.0", method=method, params=params)
    if request_id is not None:
        message["id"] = request_id
    peer.stdin.write((json.dumps(message) + "\n").encode())
    if request_id is None:
        return
    deadline = time.monotonic() + 6
    while select.select([peer.stdout], [], [], max(0, deadline - time.monotonic()))[0]:
        reply = json.loads(peer.stdout.readline())
        if reply.get("id") == request_id:
            return reply["result"]
    raise TimeoutError(method)


with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    project = root / "project"
    project.mkdir()
    hook = root / "hold"
    hook.write_text("""#!/usr/bin/env python3
from pathlib import Path
import time, sys
sys.stdin.read()
root = Path(__file__).parent
if (root / "armed").exists():
    (root / "ready").touch()
    for _ in range(400):
        if (root / "release").exists():
            break
        time.sleep(.05)
    else:
        (root / "expired").touch()
print("{}")
""")
    hook.chmod(0o700)
    options = dict(cwd=root, env=env, stdin=subprocess.DEVNULL, capture_output=True, check=True, timeout=60)
    subprocess.run([*cli, "hook-config", "create", "--project", project, "--pre-invocation", hook], **options)
    turn = [*cli, "acp", "turn", "start", "--project", project, "--model", "gemini-4-hydrogen", "--effort", "low"]
    marker = secrets.token_hex(6)
    seed = subprocess.run([*turn, "--text", f"Remember the marker {marker}. Reply only READY. No tools."], **options)
    sid = json.loads(seed.stdout)["result"]["session_id"]
    (root / "armed").touch()
    with subprocess.Popen([*turn, "--session", sid, "--text", "Reply only with the marker from my previous message. No tools."],
                          cwd=root, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as owner:
        try:
            deadline = time.monotonic() + 20
            while not (root / "ready").exists():
                assert owner.poll() is None and time.monotonic() < deadline
                time.sleep(.05)
            with subprocess.Popen(["agy", "acp"], cwd=root, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, bufsize=0) as peer:
                try:
                    rpc(peer, "initialize", dict(protocolVersion=1, clientCapabilities={}), 1)
                    result = rpc(peer, "session/resume", dict(sessionId=sid, cwd=str(project), mcpServers=[]), 2)
                    assert {"model", "mode", "thought_level"} <= {item["id"] for item in result["configOptions"]}
                    rpc(peer, "session/cancel", dict(sessionId=sid))
                    rpc(peer, "session/list", dict(cwd=str(project)), 3)
                    assert owner.poll() is None and not (root / "expired").exists()
                    (root / "release").touch()
                    out, err = owner.communicate(timeout=45)
                    assert owner.returncode == 0, err
                    completed = json.loads(out)["result"]
                    assert completed["session_id"] == sid and completed["stop_reason"] == "end_turn"
                    assert completed["text"].strip() == marker
                    assert completed["settings"]["model"] == "gemini-4-hydrogen"
                    assert completed["settings"]["thought_level"] == "low"
                finally:
                    peer.kill()
        finally:
            (root / "release").touch()
            owner.kill()
