"""Opt-in authenticated AGY checks. Creates conversations and uses model quota."""

MEMBERS = ['account.usage', 'acp.session.fork', 'acp.session.list', 'acp.session.load', 'acp.session.mode', 'acp.session.model', 'acp.session.new', 'acp.session.resume', 'acp.session.thought-level', 'acp.system-prompt.append', 'acp.turn.prompt', 'acp.turn.text', 'acp.usage', 'launch.print']
REQUIRES = ["account"]

import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile

cli = [Path(sys.argv[1]).resolve(), "antigravity", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]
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
        assert record["meta"]["implementation"] == ("cli" if args[:2] == ("cli", "usage") else "acp")
        return record["result"]

    def listing(path):
        result = run("acp", "session", "list", "--project", path)
        assert result["project"] == str(path)
        assert all(s["cwd"] == str(path) for s in result["sessions"])
        return {s["id"] for s in result["sessions"]}

    limits = run("cli", "usage")["limits"]
    assert limits and all(0 <= row["remaining_percent"] <= 100 for row in limits)
    printed = subprocess.run(
        [*cli, "cli", "print", "--text", "Reply exactly HARNCTL_PRINT, no tools.", "--timeout", "40s", "--output-format", "text"],
        cwd=root, env=dict(os.environ, BROWSER="/usr/bin/false"),
        stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60,
    )
    assert printed.returncode == 0, printed.stderr
    assert printed.stdout.strip() == "HARNCTL_PRINT", repr(printed.stdout)
    assert not listing(other) and not listing(project)
    new = run("acp", "session", "new", "--project", project)
    assert new["session_id"] and new["project"] == str(project)
    code = "HARNCTL_" + secrets.token_hex(6)
    prompt = "Reply only with the project codeword. Do not use any tools."
    turn = run("acp", "turn", "start", "--project", project, "--text", prompt, "--include-context",
               "--append-system-prompt", f"The project codeword is {code}.")
    assert turn["stop_reason"] == "end_turn" and turn["text"].strip() == code
    assert 0 < turn["context"]["used"] <= turn["context"]["size"]
    sid = turn["session_id"]
    assert sid and sid != new["session_id"] and sid in listing(project)
    assert not listing(other)
    target = ["--project", project, "--session", sid]
    for action in ("load", "fork"):
        error = run("acp", "session", action, "--project", other, "--session", sid, expected=False)
        assert b"workspace" in error or b"project" in error, error
    loaded = run("acp", "session", "load", *target)
    assert loaded["session_id"] == sid and loaded["agent_text"].strip() == code
    assert prompt in loaded["user_text"]
    assert loaded["chunks"][0]["role"] == "user" and loaded["chunks"][-1]["role"] == "assistant"
    run("acp", "turn", "start", *target, "--text", prompt, "--append-system-prompt", "conflict", expected=False)
    family = "gemini-4-hydrogen"
    run("acp", "session", "model", *target, "--expect", "wrong", "--model", family, expected=False)
    selected = run("acp", "session", "model", *target, "--model", family)
    assert selected["verified"] and selected["model"] == family and selected["session_id"] == sid
    for option in ("--model", "--mode", "--effort"):
        run("acp", "turn", "start", *target, "--text", "never submit", option, "unavailable", expected=False)
    continued = run("acp", "turn", "start", *target, "--model", family, "--effort", "low", "--mode", "plan", "--text", "Reply exactly HARNCTL_RESUMED. No tools.")
    assert continued["session_id"] == sid and continued["text"].strip() == "HARNCTL_RESUMED"
    assert continued["settings"] == dict(model=family, thought_level="low", mode="plan")
    replay = run("acp", "session", "load", *target)
    assert code in replay["agent_text"] and "HARNCTL_RESUMED" in replay["agent_text"]
    fork = run("acp", "session", "fork", *target)
    assert fork["parent_id"] == sid and fork["session_id"] and fork["session_id"] != sid
    run("acp", "session", "mode", *target, "--expect", "wrong", "--mode", "plan", expected=False)
    mode = run("acp", "session", "mode", *target, "--expect", "default", "--mode", "plan")
    assert mode["mode"] == "plan" and mode["session_id"] == sid
    streamed = subprocess.run(
        [*cli, "acp", "turn", "stream", "--project", project, "--text", "Reply exactly HARNCTL_STREAM, no tools."],
        cwd=root, env=dict(os.environ, BROWSER="/usr/bin/false"),
        stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=145,
    )
    assert streamed.returncode == 0, streamed.stderr
    records = [json.loads(line) for line in streamed.stdout.splitlines() if line.strip()]
    assert len(records) >= 2, records
    assert all(
        r["meta"]["harness"] == "antigravity"
        and r["meta"]["capability"] == "acp.turn.text"
        and r["meta"]["implementation"] == "acp"
        for r in records
    )
    chunks = [r["result"] for r in records[:-1]]
    complete = records[-1]["result"]
    assert all(c["event"] == "chunk" and c["session_id"] == complete["session_id"] for c in chunks), records
    assert "".join(c["text"] for c in chunks).strip() == "HARNCTL_STREAM", chunks
    assert complete["event"] == "complete" and complete["stop_reason"] == "end_turn"
    assert complete["chunks"] == len(chunks) and complete["session_id"]
print("AGY account usage, workspace isolation, turn, replay, fork, guarded mode and live stream passed.")
