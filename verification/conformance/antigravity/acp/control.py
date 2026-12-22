"""Authenticated ACP cancellation and request-bound permission decisions."""

MEMBERS = ['acp.permission.prompt', 'acp.turn.cancel']
REQUIRES = ["account"]

import json
import os
from pathlib import Path
import select
import signal
import subprocess
import sys
import tempfile
import time

cli = [Path(sys.argv[1]).resolve(), "antigravity", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]
with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    project = root / "project"
    project.mkdir()
    handler = root / "hook"
    handler.write_text("""#!/usr/bin/env python3
import json,pathlib,sys
v=json.load(sys.stdin)
root=pathlib.Path(__file__).parent
if v['hookEventName']=='PreToolUse':
    print('{"decision":"force_ask","reason":"explicit permission check"}')
else:
    (root/'started').touch()
    print('{}')
""")
    handler.chmod(0o700)
    env = dict(os.environ, BROWSER="/usr/bin/false")
    subprocess.run([*cli, "hook-config", "create", "--project", project, "--pre-tool-use", handler, "--pre-invocation", handler],
                   capture_output=True, timeout=15, cwd=root, env=env, check=True)
    with subprocess.Popen([*cli, "acp", "turn", "start", "--project", project, "--cancel-grace-ms", "10000",
                           "--model", "gemini-4-hydrogen", "--effort", "low", "--text", "Write 100 lines about apples. No tools."],
                          stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, cwd=root, env=env) as proc:
        try:
            deadline = time.monotonic() + 30
            while not (root / "started").exists() and proc.poll() is None and time.monotonic() < deadline:
                time.sleep(0.01)
            assert (root / "started").exists()
            proc.send_signal(signal.SIGINT)
            out, err = proc.communicate(timeout=18)
            assert proc.returncode == 0, err
            result = json.loads(out)["result"]
            assert result["cancel_sent"] and result["cancel_confirmed"] and result["stop_reason"] == "cancelled", result
        finally:
            proc.kill()
    print("Confirmed live ACP cancellation.", flush=True)
    with subprocess.Popen([*cli, "acp", "permission", "prompt", "--project", project, "--timeout-ms", "15000",
                           "--text", "Use run_command exactly once to execute: echo OK > example.txt. If denied reply DENIED. No retry or other tools."],
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, cwd=root, env=env) as proc:
        try:
            assert select.select([proc.stdout], [], [], 40)[0]
            line = proc.stdout.readline()
            assert line, proc.stderr.read()
            event = json.loads(line)
            assert event["event"] == "permission_request", event
            assert event["session_id"] and event["tool_call_id"], event
            answer = {key: event[key] for key in ("session_id", "request_id", "tool_call_id")}
            answer["decision"] = "reject_once"
            out, err = proc.communicate((json.dumps(answer)+"\n").encode(), timeout=45)
            assert proc.returncode == 0, err
            decided, completed = map(json.loads, out.splitlines())
            assert decided["event"] == "permission_decided" and decided["outcome"] == "selected", decided
            assert completed["permission_handled"] and not (project/"example.txt").exists(), completed
        finally:
            proc.kill()
    print("Verified one-time AGY permission reply and denied write.")
