"""Opt-in authenticated AGY checks. Creates conversations and uses model quota."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

cli = [Path(sys.argv[1]).resolve(), "antigravity", "--trace=" + sys.argv[2]]
with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    project, other = root / "project", root / "other"
    project.mkdir()
    other.mkdir()

    def run(*args, expected=True):
        proc = subprocess.run([*cli, *args], cwd=root, env=dict(os.environ, BROWSER="/usr/bin/false"),
                              stdin=subprocess.DEVNULL, capture_output=True, timeout=145)
        if not expected:
            assert proc.returncode != 0 and not proc.stdout
            return proc.stderr
        assert proc.returncode == 0, proc.stderr
        record = json.loads(proc.stdout)
        assert record["meta"]["harness"] == "antigravity"
        assert record["meta"]["implementation"] == ("cli" if args[0] == "usage" else "acp")
        return record["result"]

    def listing(path):
        result = run("session", "list", "--project", path)
        assert result["project"] == str(path)
        assert all(s["cwd"] == str(path) for s in result["sessions"])
        return {s["id"] for s in result["sessions"]}

    limits = run("usage")["limits"]
    assert limits and all(0 <= row["remaining_percent"] <= 100 for row in limits)
    assert not listing(other) and not listing(project)
    new = run("session", "new", "--project", project)
    assert new["session_id"] and new["project"] == str(project)
    prompt = "Reply with exactly HARNCTL_OK. Do not use any tools."
    turn = run("turn", "start", "--project", project, "--text", prompt)
    assert turn["stop_reason"] == "end_turn" and turn["text"].strip() == "HARNCTL_OK"
    sid = turn["session_id"]
    assert sid and sid != new["session_id"] and sid in listing(project)
    assert not listing(other)
    target = ["--project", project, "--session", sid]
    for action in ("load", "fork"):
        error = run("session", action, "--project", other, "--session", sid, expected=False)
        assert b"workspace" in error or b"project" in error, error
    loaded = run("session", "load", *target)
    assert loaded["session_id"] == sid and loaded["agent_text"].strip() == "HARNCTL_OK"
    assert prompt in loaded["user_text"]
    assert loaded["chunks"][0]["role"] == "user" and loaded["chunks"][-1]["role"] == "assistant"
    continued = run("turn", "start", *target, "--text", "Reply exactly HARNCTL_RESUMED. No tools.")
    assert continued["session_id"] == sid and continued["text"].strip() == "HARNCTL_RESUMED"
    replay = run("session", "load", *target)
    assert "HARNCTL_OK" in replay["agent_text"] and "HARNCTL_RESUMED" in replay["agent_text"]
    fork = run("session", "fork", *target)
    assert fork["parent_id"] == sid and fork["session_id"] and fork["session_id"] != sid
    run("session", "mode", *target, "--expect", "wrong", "--mode", "plan", expected=False)
    mode = run("session", "mode", *target, "--expect", "default", "--mode", "plan")
    assert mode["mode"] == "plan" and mode["session_id"] == sid
print("AGY account usage, workspace isolation, turn, replay, fork and guarded mode passed.")
