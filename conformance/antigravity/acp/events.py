"""Authenticated ACP lifecycle, context and tool event checks."""

MEMBERS = ['acp.session.close', 'acp.turn.events', 'acp.turn.tool-calls']
REQUIRES = ["account"]

import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile

base = [Path(sys.argv[1]).resolve(), "antigravity", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]
cli = [*base, "acp", "turn", "events"]
with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    project = root / "project"
    project.mkdir()
    token = secrets.token_hex(8)
    (project / "example.txt").write_text(token)

    def run(directory, *args, fail=False):
        result = subprocess.run([*cli, "--project", directory, *args], cwd=root,
                                env=dict(os.environ, BROWSER="/usr/bin/false"), timeout=130,
                                capture_output=True, stdin=subprocess.DEVNULL, text=True)
        if fail:
            assert result.returncode and not result.stdout
            return
        assert result.returncode == 0, result.stderr
        assert token not in result.stdout and "example.txt" not in result.stdout, result.stdout
        records = [json.loads(line) for line in result.stdout.splitlines()]
        assert all(r["meta"]["capability"] == "acp.turn.events" for r in records)
        return [r["result"] for r in records]

    rows = run(project, "--tools", "--close", "--text", "Read example.txt once with read_file and reply only with its contents. No other tools.")
    sid = rows[0]["session_id"]
    assert sid and all(row["session_id"] == sid for row in rows)
    events = [row["event"] for row in rows]
    assert events[0] == "session_created" and events[-2:] == ["turn_completed", "session_closed"], rows
    assert rows[-2]["stop_reason"] == "end_turn", rows
    assert events.index("turn_active") < events.index("tool_call") < events.index("tool_call_update"), rows
    tool = rows[events.index("tool_call")]["tool_call_id"]
    assert any(r.get("tool_call_id") == tool and r.get("status") == "completed" for r in rows), rows
    assert any(r["event"] == "context" and 0 < r["used"] <= r["size"] for r in rows), rows
    replay = subprocess.run([*base, "acp", "session", "load", "--project", project, "--session", sid],
                            cwd=root, env=dict(os.environ, BROWSER="/usr/bin/false"), timeout=30, check=True,
                            stdin=subprocess.DEVNULL, capture_output=True)
    calls = json.loads(replay.stdout)["result"]["tools"]
    assert any(r["tool_call_id"] == tool and r["name"] == "read_file" and r["status"] == "completed" for r in calls), calls
    assert token not in str(calls) and "example.txt" not in str(calls)
    resume = ["--session", sid, "--text", "Reply OK. No tools."]
    run(root, *resume, fail=True)
    records = run(project, *resume)
    assert records[0] == dict(event="session_resumed", session_id=sid)
    assert records[-1]["event"] == "turn_completed", records
print("AGY scoped lifecycle, active tool, context, resume and explicit close verified.")
