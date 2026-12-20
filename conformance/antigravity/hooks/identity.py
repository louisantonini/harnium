"""Correlate a live native print process with a persisted conversation through project hooks."""

MEMBERS = ["hooks.register.config", "hooks.SessionStart", "hooks.PreInvocation", "hooks.PostInvocation", "hooks.Stop"]
REQUIRES = ["account"]

import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
import time

cli = [Path(sys.argv[1]).resolve(), "antigravity", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]
env = dict(os.environ, BROWSER="/usr/bin/false")


def run(*args):
    result = subprocess.run([*cli, *args], cwd=project, env=env, stdin=subprocess.DEVNULL,
                            capture_output=True, check=True, timeout=30)
    return json.loads(result.stdout)["result"]


with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    project = root / "project"
    project.mkdir()
    hook = root / "observe"
    hook.write_text("""#!/usr/bin/env python3
import json, os, sys, time
from pathlib import Path
root = Path(__file__).parent
event = json.load(sys.stdin)
name = event["hookEventName"]
with (root / "events").open("a") as out:
    print(json.dumps([name, os.getppid(), event["conversationId"], event.get("fullyIdle")]), file=out)
if name == "PreInvocation":
    (root / "ready").touch()
    for _ in range(150):
        if (root / "release").exists():
            break
        time.sleep(0.05)
print("{}")
""")
    hook.chmod(0o700)
    run("hooks", "create", "--project", project, "--session-start", hook,
        "--pre-invocation", hook, "--post-invocation", hook, "--stop", hook)

    def events():
        return [json.loads(line) for line in (root / "events").read_text().splitlines()]

    token = secrets.token_hex(6)
    prompt = f"Reply exactly {token}. No tools."
    with subprocess.Popen(["agy", "--model=gemini-4-hydrogen", "--effort=low", "--print-timeout=40s",
                           "--output-format=text", "--print", prompt], cwd=project, env=env,
                          stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as proc:
        try:
            deadline = time.monotonic() + 30
            while not (root / "ready").exists() and proc.poll() is None and time.monotonic() < deadline:
                time.sleep(0.05)
            assert (root / "ready").exists()
            before = events()
            assert [r[0] for r in before] == ["SessionStart", "PreInvocation"]
            sid = before[0][2]
            assert sid and all(row[1:3] == [proc.pid, sid] for row in before)
            instances = run("process", "instance", "list", "--project", project)["instances"]
            assert any(row["pid"] == proc.pid for row in instances)
            (root / "release").touch()
            out, err = proc.communicate(timeout=50)
            assert proc.returncode == 0 and out.strip() == token, err
        finally:
            proc.kill()
    rows = events()
    assert [r[0] for r in rows] == ["SessionStart", "PreInvocation", "PostInvocation", "Stop"]
    assert all(row[1:3] == [proc.pid, sid] for row in rows)
    assert rows[-1][3] is True
    replay = run("acp", "session", "load", "--project", project, "--session", sid)
    assert replay["session_id"] == sid and prompt in replay["user_text"]
    assert replay["agent_text"].strip() == token
