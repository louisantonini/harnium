"""Synthetic end-to-end CLI checks for `harnctl antigravity acp turn stream` (`acp.turn.text`).

Uses a disposable local fake `agy` script in an isolated temporary PATH.
Never invokes real `agy` or `antigravity`, never accesses user sessions or external networks,
and makes no live TUI synchrony claim.
"""
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile

binary = Path(sys.argv[1]).resolve()

FAKE_AGY = r"""#!/usr/bin/python3 -u
import json, os, sys, time

if len(sys.argv) >= 2 and sys.argv[1] == "--version":
    print("1.5.31")
    sys.exit(0)

if len(sys.argv) < 2 or sys.argv[1] != "acp":
    sys.exit(2)

gate = os.environ.get("FAKE_AGY_GATE")
stall = os.environ.get("FAKE_AGY_STALL") == "1"
known_project = os.environ.get("FAKE_AGY_PROJECT", "")
known_session = os.environ.get("FAKE_AGY_SESSION", "sess-existing-1")

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    msg = json.loads(line)
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}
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
                        "resume": {}, "close": {}, "load": {},
                        "list": {}, "additionalDirectories": {}, "fork": {}
                    }
                }
            }
        })
    elif method == "session/new":
        assert params.get("mcpServers") == []
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": "sess-new-stream",
                "models": {"currentModelId": "model-a", "availableModels": []},
                "modes": {"currentModeId": "default", "availableModes": []}
            }
        })
    elif method == "session/list":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessions": [
                    {"sessionId": "sess-unrelated", "cwd": "/tmp/unrelated-workspace"},
                    {"sessionId": known_session, "cwd": known_project}
                ]
            }
        })
    elif method == "session/resume":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {"sessionId": params["sessionId"]}
        })
    elif method == "session/prompt":
        sid = params["sessionId"]
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "first "}
                }
            }
        })
        if stall:
            time.sleep(30)
            sys.exit(0)
        if gate:
            deadline = time.monotonic() + 5.0
            while not os.path.exists(gate):
                if time.monotonic() > deadline:
                    sys.exit(3)
                time.sleep(0.01)
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "second"}
                }
            }
        })
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {"stopReason": "end_turn"}
        })
"""

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp).resolve()
    bin_dir = root / "bin"
    project = root / "project"
    bin_dir.mkdir()
    project.mkdir()
    fake_agy = bin_dir / "agy"
    fake_agy.write_text(FAKE_AGY)
    fake_agy.chmod(0o700)

    base_env = {
        "PATH": f"{bin_dir}:/usr/bin:/bin",
        "HOME": str(root),
        "BROWSER": "/usr/bin/false",
        "FAKE_AGY_PROJECT": str(project),
        "FAKE_AGY_SESSION": "sess-existing-1",
    }

    # 1. Discovery reports acp.turn.text as implemented and bound to `acp turn stream`.
    caps_proc = subprocess.run(
        [binary, "antigravity", "bindings"],
        env=base_env,
        cwd=root,
        capture_output=True,
        timeout=10,
    )
    assert caps_proc.returncode == 0, caps_proc.stderr
    caps = json.loads(caps_proc.stdout)["result"]
    assert caps["version_match"] is True
    assert set(caps["counts"]) == {"commands", "implemented", "native", "derived"}
    assert caps["commands"]["acp turn stream"] == "acp.turn.text"
    turn_text = caps["interfaces"]["acp"]["acp.turn.text"]
    assert turn_text["implemented"] is True
    assert turn_text["available"] is None
    assert turn_text["implementation"]["id"] == "acp"
    assert "verified" not in turn_text
    assert "test" not in turn_text["implementation"]
    assert "tested_version" not in turn_text["implementation"]
    assert turn_text["contract"]["output"]["mode"] == "ndjson"

    # 2. Live streaming delivers chunk 1 BEFORE fake agy sends chunk 2 or end_turn.
    gate = root / "release.gate"
    trace = root / "trace.jsonl"
    trace.write_text("")
    env_live = dict(base_env, FAKE_AGY_GATE=str(gate))
    proc = subprocess.Popen(
        [
            binary,
            "antigravity",
            f"--trace={trace}",
            "acp",
            "turn",
            "stream",
            "--project",
            str(project),
            "--text",
            "hello",
        ],
        env=env_live,
        cwd=root,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        assert select.select([proc.stdout], [], [], 5)[0], "timed out waiting for live chunk 1"
        line1 = proc.stdout.readline()
        assert line1.strip(), f"empty stdout; rc={proc.poll()} stderr={proc.stderr.read()!r}"
        rec1 = json.loads(line1)
        assert rec1["meta"] == {
            "harness": "antigravity",
            "namespace": "acp", "binding": "acp.turn.text",
            "implementation": "acp",
            "outcome": "observed",
        }
        assert rec1["result"] == {
            "event": "chunk",
            "session_id": "sess-new-stream",
            "seq": 1,
            "text": "first ",
        }
        assert proc.poll() is None, "process should still be waiting for gate before completion"

        # Now release chunk 2 and end_turn.
        gate.write_text("go")
        rest = [json.loads(line) for line in proc.stdout.read().splitlines() if line.strip()]
        stderr = proc.stderr.read()
        assert proc.wait(timeout=5) == 0, stderr
        assert len(rest) == 2, rest
        assert rest[0]["result"] == {
            "event": "chunk",
            "session_id": "sess-new-stream",
            "seq": 2,
            "text": "second",
        }
        assert rest[1]["result"] == {
            "event": "complete",
            "session_id": "sess-new-stream",
            "stop_reason": "end_turn",
            "chunks": 2,
            "bytes": 12,
        }
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)

    trace_records = [json.loads(line) for line in trace.read_text().splitlines() if line.strip()]
    assert trace_records[-1] == {
        "harness": "antigravity",
        "namespace": "acp", "binding": "acp.turn.text",
        "implementation": "acp",
        "outcome": "streamed",
    }

    # 3. Bounded --max-chunks 1 stops early even when server stalls forever.
    env_stall = dict(base_env, FAKE_AGY_STALL="1")
    bounded = subprocess.run(
        [
            binary,
            "antigravity",
            "acp",
            "turn",
            "stream",
            "--project",
            str(project),
            "--session",
            "sess-existing-1",
            "--text",
            "bounded",
            "--max-chunks",
            "1",
        ],
        env=env_stall,
        cwd=root,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=5,
    )
    assert bounded.returncode == 0, bounded.stderr
    lines = [json.loads(line)["result"] for line in bounded.stdout.splitlines() if line.strip()]
    assert lines == [
        {"event": "chunk", "session_id": "sess-existing-1", "seq": 1, "text": "first "},
        {
            "event": "truncated",
            "session_id": "sess-existing-1",
            "reason": "max_chunks",
            "chunks": 1,
            "bytes": 6,
        },
    ]

    # 4. Invalid bounds fail closed before streaming.
    for bad_args in (["--max-chunks", "0"], ["--max-bytes", "0"], ["--timeout-ms", "0"]):
        bad = subprocess.run(
            [
                binary,
                "antigravity",
                "turn",
                "stream",
                "--project",
                str(project),
                "--text",
                "bad",
                *bad_args,
            ],
            env=base_env,
            cwd=root,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=5,
        )
        assert bad.returncode != 0 and not bad.stdout, (bad_args, bad.stdout, bad.stderr)

print("Synthetic AGY live ACP text streaming CLI checks passed.")
