"""Synthetic CLI verification for guarded Antigravity ACP prompt cancel via local SIGINT.

Verification scope:
- Uses a disposable fake `agy` executable in a temporary PATH and isolated temporary HOME.
- Never invokes real `agy` or `antigravity`, never accesses user data/accounts/sessions,
  performs no external PID control or attachment, and makes no live TUI synchrony claim.
"""
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time

binary = Path(sys.argv[1]).resolve()
trace_path = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None


FAKE_AGY_SCRIPT = """#!/usr/bin/python3 -u
import json, os, sys, threading, time

if len(sys.argv) >= 2 and sys.argv[1] == "--version":
    print("1.5.31")
    sys.exit(0)

if len(sys.argv) < 2 or sys.argv[1] != "acp":
    sys.stderr.write(f"unexpected args: {sys.argv[1:]}\\n")
    sys.exit(2)

mode = os.environ.get("MOCK_AGY_MODE", "cancel_ok")
marker = os.environ["MOCK_AGY_MARKER"]
log_path = os.environ["MOCK_AGY_LOG"]

write_lock = threading.Lock()
events = []
cancel_event = threading.Event()

def send(obj):
    with write_lock:
        sys.stdout.write(json.dumps(obj) + "\\n")
        sys.stdout.flush()

def record(ev):
    events.append(ev)
    with open(log_path, "w") as f:
        json.dump(events, f)

def prompt_worker(req_id, sid):
    send({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {
            "sessionId": sid,
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "cli-partial "}
            }
        }
    })
    with open(marker, "w") as f:
        f.write("ready")
    if mode == "ignore_cancel":
        time.sleep(5.0)
        return
    cancel_event.wait(timeout=4.0)
    send({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {
            "sessionId": sid,
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "stopped"}
            }
        }
    })
    send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "cancelled"}})

worker = None
for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    msg = json.loads(line)
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}
    record({"method": method, "id": req_id, "params": params})
    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": 1,
                "agentInfo": {"name": "Antigravity ACP Server", "version": "1.5.31"},
                "agentCapabilities": {
                    "loadSession": True,
                    "sessionCapabilities": {
                        "resume": {}, "close": {}, "load": {}, "list": {},
                        "additionalDirectories": {}, "fork": {}
                    }
                }
            }
        })
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": "cli-sess-1"}})
    elif method == "session/prompt":
        worker = threading.Thread(target=prompt_worker, args=(req_id, params["sessionId"]), daemon=True)
        worker.start()
    elif method == "session/cancel":
        cancel_event.set()
    else:
        send({"jsonrpc": "2.0", "id": req_id, "error": {"code": -32601, "message": "unsupported"}})

if worker is not None:
    worker.join(timeout=0.5)
"""


def wait_for_file(path: Path, timeout: float = 5.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if path.exists():
            return
        time.sleep(0.01)
    raise AssertionError(f"timed out waiting for {path}")


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    bin_dir = root / "bin"
    bin_dir.mkdir()
    project = root / "project"
    project.mkdir()
    fake_agy = bin_dir / "agy"
    fake_agy.write_text(FAKE_AGY_SCRIPT)
    fake_agy.chmod(0o700)

    base_env = {
        "PATH": f"{bin_dir}:/usr/bin:/bin",
        "HOME": str(root),
        "XDG_CONFIG_HOME": str(root),
        "XDG_CACHE_HOME": str(root),
        "BROWSER": "/usr/bin/false",
    }

    # 1. Successful guarded cancel on local SIGINT
    marker1 = root / "marker1"
    log1 = root / "log1.json"
    env1 = {**base_env, "MOCK_AGY_MODE": "cancel_ok", "MOCK_AGY_MARKER": str(marker1), "MOCK_AGY_LOG": str(log1)}
    cmd1 = [str(binary), "antigravity"]
    if trace_path is not None:
        cmd1.append(f"--trace={trace_path}")
    cmd1.extend(["acp", "turn", "start", "--project", str(project), "--text", "hello", "--cancel-grace-ms", "2000"])

    proc1 = subprocess.Popen(cmd1, env=env1, cwd=str(project), stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    wait_for_file(marker1)
    os.kill(proc1.pid, signal.SIGINT)
    stdout1, stderr1 = proc1.communicate(timeout=10)
    assert proc1.returncode == 0, f"expected 0, got {proc1.returncode}: stderr={stderr1!r}"
    payload1 = json.loads(stdout1)
    assert payload1["meta"]["capability"] == "acp.turn.prompt"
    assert payload1["meta"]["outcome"] == "confirmed"
    res1 = payload1["result"]
    assert res1["session_id"] == "cli-sess-1"
    assert res1["stop_reason"] == "cancelled"
    assert res1["cancel_sent"] is True
    assert res1["cancel_confirmed"] is True
    assert res1["text"] == "cli-partial stopped"

    events1 = json.loads(log1.read_text())
    cancels1 = [e for e in events1 if e["method"] == "session/cancel"]
    assert len(cancels1) == 1 and cancels1[0]["params"]["sessionId"] == "cli-sess-1"

    # 2. Fail closed when server ignores session/cancel
    marker2 = root / "marker2"
    log2 = root / "log2.json"
    env2 = {**base_env, "MOCK_AGY_MODE": "ignore_cancel", "MOCK_AGY_MARKER": str(marker2), "MOCK_AGY_LOG": str(log2)}
    cmd2 = [str(binary), "antigravity", "acp", "turn", "start", "--project", str(project), "--text", "hang", "--cancel-grace-ms", "300"]
    proc2 = subprocess.Popen(cmd2, env=env2, cwd=str(project), stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    wait_for_file(marker2)
    t0 = time.monotonic()
    os.kill(proc2.pid, signal.SIGINT)
    stdout2, stderr2 = proc2.communicate(timeout=5)
    elapsed = time.monotonic() - t0
    assert proc2.returncode != 0, f"expected non-zero fail-closed exit, got 0: stdout={stdout2!r}"
    assert elapsed < 3.0, f"expected bounded cancel grace timeout, took {elapsed:.2f}s"

    # 3. Fail closed on invalid --cancel-grace-ms 0
    bad = subprocess.run(
        [str(binary), "antigravity", "acp", "turn", "start", "--project", str(project), "--text", "x", "--cancel-grace-ms", "0"],
        env=env1,
        cwd=str(project),
        capture_output=True,
        text=True,
        timeout=10,
    )
    assert bad.returncode != 0, "zero --cancel-grace-ms must be rejected"

print("Synthetic Antigravity ACP SIGINT cancel CLI checks passed.")
