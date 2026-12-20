"""Verify hooks subagent events filtering, zero leakage, preservation, and process cleanup on loopback ACP."""
MEMBERS = ["subagents.events"]

import json
from pathlib import Path
import select
import signal
import subprocess
import sys
import tempfile
import time
import uuid

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "hook-config" / "shared"))
from filesystem_fixture import snapshot
from loopback import cleanup_pid, init_dummy_auth, isolated_env, start_server, wait_for_exit

binary = Path(sys.argv[1]).resolve()
cli = [binary, "antigravity", f"--trace={Path(sys.argv[2]).resolve()}"]
setup_cli = [binary, "antigravity"]

with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    home, tmp_dir, project = root / "home", root / "tmp", root / "project"
    for d in (home, tmp_dir, project):
        d.mkdir()

    events_log = root / "events.jsonl"
    hook = root / "hook_logger.py"
    hook.write_text(
        f"""#!/usr/bin/env python3
import json, pathlib, sys
event = json.load(sys.stdin)
with pathlib.Path({json.dumps(str(events_log))}).open("a") as f:
    f.write(json.dumps(event) + "\\n")
print("{{}}")
"""
    )
    hook.chmod(0o700)

    srv = start_server(
        tool_call=(
            "invoke_subagent",
            {
                "TypeName": "research",
                "Role": "Loopback Child",
                "Prompt": "Reply CHILD_TASK_MARKER only.",
                "Workspace": "inherit",
            },
        )
    )
    try:
        env = isolated_env(home, tmp_dir, f"http://127.0.0.1:{srv.server_port}")
        init_dummy_auth(env, home)

        # Setup hook config and run one real loopback ACP turn that spawns a subagent without trace credit.
        subprocess.run(
            [
                *setup_cli, "hook-config", "create", "--project", project,
                "--session-start", hook, "--pre-tool-use", hook, "--post-tool-use", hook,
                "--pre-invocation", hook, "--post-invocation", hook, "--stop", hook,
            ],
            env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, check=True, timeout=15,
        )
        turn = subprocess.run(
            [*setup_cli, "acp", "turn", "start", "--project", project, "--text", "spawn loopback child"],
            env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, text=True, check=True, timeout=30,
        )
        parent_sid = json.loads(turn.stdout)["result"]["session_id"]

        raw_lines = [line for line in events_log.read_text().splitlines() if line.strip()]
        records = [json.loads(line) for line in raw_lines]
        child_starts = [
            r for r in records
            if r["rootConversationId"] == parent_sid
            and r["conversationId"] != parent_sid
            and r["hookEventName"] == "SessionStart"
        ]
        assert len(child_starts) == 1, records
        child_sid = child_starts[0]["conversationId"]

        before_project = snapshot(project)
        before_home = snapshot(home)

        # 1. Filter real parent+child+tool stream plus a synthetic foreign-root record; verify no leakage or writes.
        foreign = dict(child_starts[0], rootConversationId=str(uuid.uuid4()), conversationId=str(uuid.uuid4()))
        stream_input = json.dumps(foreign) + "\n" + "\n".join(raw_lines) + "\n"
        filtered = subprocess.run(
            [*cli, "hooks", "subagent", "events", "--root", parent_sid],
            input=stream_input, env=env, cwd=project, capture_output=True, text=True, timeout=10,
        )
        assert filtered.returncode == 0, filtered.stderr
        for secret in ("lastUserInput", "transcriptPath", "artifactDirectoryPath", "CHILD_TASK_MARKER", "spawn loopback child"):
            assert secret not in filtered.stdout, f"leaked {secret!r} in output"

        rows = [json.loads(line)["result"] for line in filtered.stdout.splitlines() if line.strip()]
        lifecycle = {"SessionStart", "PreInvocation", "PostInvocation", "Stop"}
        expected = [
            {
                "root": parent_sid,
                "child": child_sid,
                "event": r["hookEventName"],
                "model": r.get("modelName"),
                "invocation": r.get("invocationNum"),
                "fully_idle": r.get("fullyIdle"),
            }
            for r in records
            if r["rootConversationId"] == parent_sid
            and r["conversationId"] == child_sid
            and r["hookEventName"] in lifecycle
        ]
        assert rows == expected, (rows, expected)
        names = [r["event"] for r in rows]
        assert set(names) == lifecycle and names[0] == "SessionStart" and names[-1] == "Stop", names
        assert rows[-1]["fully_idle"] is True
        assert snapshot(project) == before_project and snapshot(home) == before_home

        # 2. Rejected inputs fail with empty stdout and leave project/home untouched.
        for bad_args, bad_input in (
            (["hooks", "subagent", "events", "--root", "../invalid"], ""),
            (["hooks", "subagent", "events", "--root", parent_sid], "{not-json\n"),
        ):
            bad = subprocess.run(
                [*cli, *bad_args], input=bad_input, env=env, cwd=project,
                capture_output=True, text=True, timeout=10,
            )
            assert bad.returncode != 0 and not bad.stdout, (bad_args, bad)
        assert snapshot(project) == before_project and snapshot(home) == before_home

        # 3. Streaming SIGTERM and SIGKILL exit cleanly without residue.
        first_child_line = (json.dumps(child_starts[0]) + "\n").encode()
        for sig in (signal.SIGTERM, signal.SIGKILL):
            pid = None
            with subprocess.Popen(
                [*cli, "hooks", "subagent", "events", "--root", parent_sid],
                env=env, cwd=project, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, bufsize=0,
            ) as proc:
                pid = proc.pid
                try:
                    proc.stdin.write(first_child_line)
                    proc.stdin.flush()
                    deadline = time.monotonic() + 10
                    while time.monotonic() < deadline:
                        if select.select([proc.stdout], [], [], max(0.05, deadline - time.monotonic()))[0]:
                            emitted = proc.stdout.readline().decode()
                            assert json.loads(emitted)["result"]["child"] == child_sid
                            break
                    else:
                        raise AssertionError("subagent events did not stream first event")
                    proc.send_signal(sig)
                    rc = proc.wait(timeout=10)
                    assert rc == -sig, (sig, rc)
                finally:
                    if proc.stdin:
                        proc.stdin.close()
                    if proc.poll() is None:
                        proc.kill()
                        proc.wait(timeout=5)
                    cleanup_pid(pid)
            wait_for_exit(pid)
            assert not list(tmp_dir.glob("harnctl-*"))
            assert snapshot(project) == before_project and snapshot(home) == before_home
    finally:
        srv.shutdown()
