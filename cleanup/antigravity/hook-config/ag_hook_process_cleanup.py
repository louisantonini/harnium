"""Verify hook subprocess and ACP child process cleanup on normal exit, SIGTERM, and SIGKILL."""
MEMBERS = [
    "hooks.PostInvocation",
    "hooks.PostToolUse",
    "hooks.PreInvocation",
    "hooks.PreToolUse",
    "hooks.SessionStart",
    "hooks.Stop",
    "hooks.register.config",
]

import json
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent / "shared"))
from filesystem_fixture import snapshot
from loopback import cleanup_pid, find_child, init_dummy_auth, isolated_env, start_server, wait_for_exit

binary = Path(sys.argv[1]).resolve()
cli = [binary, "antigravity", f"--trace={Path(sys.argv[2]).resolve()}"]
setup_cli = [binary, "antigravity"]

with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    home, tmp_dir, project = root / "home", root / "tmp", root / "project"
    for d in (home, tmp_dir, project):
        d.mkdir()
    (project / "target.txt").write_text("cleanup-target\n")

    events_log = root / "events.jsonl"
    arm_file = root / "arm"
    ready_file = root / "ready"
    hook = root / "hook_gate.py"
    hook.write_text(
        f"""#!/usr/bin/env python3
import json, os, pathlib, sys, time
root = pathlib.Path({json.dumps(str(root))})
event = json.load(sys.stdin)
name = event["hookEventName"]
with pathlib.Path({json.dumps(str(events_log))}).open("a") as f:
    f.write(json.dumps(name) + "\\n")
arm = root / "arm"
if arm.exists() and name == arm.read_text().strip():
    (root / "ready").write_text(f"{{os.getpid()}} {{os.getppid()}}")
    for _ in range(300):
        if not arm.exists():
            break
        time.sleep(0.05)
print("{{}}")
"""
    )
    hook.chmod(0o700)

    srv = start_server(tool_call=("read_file", {"Path": str(project / "target.txt")}))
    try:
        env = isolated_env(home, tmp_dir, f"http://127.0.0.1:{srv.server_port}")
        init_dummy_auth(env, home)

        reg = subprocess.run([
            *cli, "hook-config", "create", "--project", project, "--matcher", "read_file",
            "--session-start", hook, "--pre-tool-use", hook, "--post-tool-use", hook,
            "--pre-invocation", hook, "--post-invocation", hook, "--stop", hook,
        ], env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=15)
        assert reg.returncode == 0, reg.stderr
        before_project = snapshot(project)

        # 1. Normal completion exercises all 6 hooks and leaves zero child or temp residue.
        agy_pid = None
        with subprocess.Popen(
            [*setup_cli, "acp", "turn", "start", "--project", project, "--text", "normal"],
            env=env, cwd=root, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        ) as proc:
            try:
                agy_pid = find_child(proc.pid, " acp")
                out, err = proc.communicate(timeout=30)
                assert proc.returncode == 0, err
                assert json.loads(out)["result"]["stop_reason"] == "end_turn"
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)
                cleanup_pid(agy_pid)
        wait_for_exit(agy_pid)
        assert not list(tmp_dir.glob("harnctl-*"))
        assert snapshot(project) == before_project
        normal_events = [json.loads(line) for line in events_log.read_text().splitlines()]
        assert {"SessionStart", "PreInvocation", "PreToolUse", "PostToolUse", "PostInvocation", "Stop"} <= set(normal_events)

        # 2. SIGTERM during PreInvocation and SIGKILL during PreToolUse must reap both agy and the active hook child.
        for sig, gate_event in ((signal.SIGTERM, "PreInvocation"), (signal.SIGKILL, "PreToolUse")):
            ready_file.unlink(missing_ok=True)
            arm_file.write_text(gate_event)
            agy_pid = None
            hook_pid = None
            with subprocess.Popen(
                [*setup_cli, "acp", "turn", "start", "--project", project, "--text", f"gate-{gate_event}"],
                env=env, cwd=root, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            ) as proc:
                try:
                    agy_pid = find_child(proc.pid, " acp")
                    deadline = time.monotonic() + 20
                    while not ready_file.exists() or not ready_file.stat().st_size:
                        assert proc.poll() is None and time.monotonic() < deadline, f"{gate_event} hook never armed"
                        time.sleep(0.05)
                    hook_pid, hook_ppid = map(int, ready_file.read_text().split())
                    assert hook_ppid == agy_pid, (hook_pid, hook_ppid, agy_pid)
                    proc.send_signal(sig)
                    _, err = proc.communicate(timeout=20)
                    assert proc.returncode == -sig, (sig, proc.returncode, err)
                finally:
                    arm_file.unlink(missing_ok=True)
                    if proc.poll() is None:
                        proc.kill()
                        proc.wait(timeout=5)
            try:
                wait_for_exit(agy_pid)
                wait_for_exit(hook_pid)
            finally:
                cleanup_pid(hook_pid)
                cleanup_pid(agy_pid)
            assert not list(tmp_dir.glob("harnctl-*"))
            assert snapshot(project) == before_project

        # 3. Subsequent normal turn after abrupt kills still executes all hooks cleanly.
        events_log.unlink()
        recover = subprocess.run(
            [*setup_cli, "acp", "turn", "start", "--project", project, "--text", "recover"],
            env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30,
        )
        assert recover.returncode == 0, recover.stderr
        recovered_events = [json.loads(line) for line in events_log.read_text().splitlines()]
        assert {"SessionStart", "PreInvocation", "PreToolUse", "PostToolUse", "PostInvocation", "Stop"} <= set(recovered_events)
        assert not list(tmp_dir.glob("harnctl-*"))
        assert snapshot(project) == before_project
    finally:
        arm_file.unlink(missing_ok=True)
        srv.shutdown()
