"""Scoped Codex interactive launch --resume and --fork verification."""

MEMBERS = ['launch.control.fork', 'launch.control.resume']

import fcntl
import json
import os
from pathlib import Path
import pty
import re
import select
import struct
import subprocess
import sys
import termios
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from codex_fixture import CodexFixture  # noqa: E402

REVISION = os.environ["HARNCTL_TARGET_REVISION"]

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None

ANSI_RE = re.compile(rb"\x1b\[[0-9;?]*[a-zA-Z]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)")
UUID_RE = re.compile(r"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$")


def run_cli(args, *, env, cwd):
    return subprocess.run(
        [binary, *args],
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        timeout=20,
        capture_output=True,
        text=True,
    )


def run_pty_launch(args, *, env, cwd, expect_bytes, timeout=12.0, wait_for_exit=False):
    """Run harnctl codex cli launch in a disposable PTY and return (clean_output, alive, returncode)."""
    master, slave = pty.openpty()
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
        proc = subprocess.Popen(
            [binary, *args],
            cwd=cwd,
            env=env,
            stdin=slave,
            stdout=slave,
            stderr=slave,
            start_new_session=True,
        )
        os.close(slave)
        slave = -1
        output = bytearray()
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if select.select([master], [], [], 0.1)[0]:
                try:
                    chunk = os.read(master, 8192)
                except OSError:
                    break
                if not chunk:
                    break
                output.extend(chunk)
                if b"\x1b[6n" in chunk:
                    os.write(master, b"\x1b[1;1R")
                clean = ANSI_RE.sub(b"", bytes(output))
                if not wait_for_exit and expect_bytes and all(m in clean for m in expect_bytes):
                    break
            elif proc.poll() is not None:
                break
        if wait_for_exit:
            try:
                rc = proc.wait(timeout=max(0.5, deadline - time.monotonic()))
            except subprocess.TimeoutExpired:
                rc = proc.poll()
        else:
            rc = proc.poll()
        alive = rc is None
        if alive:
            proc.terminate()
            try:
                proc.wait(2)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
        clean = ANSI_RE.sub(b"", bytes(output)).decode("utf-8", errors="replace")
        return clean, alive, rc
    finally:
        if slave >= 0:
            os.close(slave)
        os.close(master)


# Real Codex isolated PTY handoff for --resume and --fork against a seeded local session.
with CodexFixture(default_text="seed-reply-918", model="default-local-model") as fx:
    with (fx.codex_home / "config.toml").open("a", encoding="utf-8") as fh:
        fh.write(f'\n[projects."{fx.project}"]\ntrust_level = "trusted"\n')

    pty_env = dict(fx.env)
    pty_env["TERM"] = "xterm-256color"

    # Launch help advertises --resume and --fork.
    launch_help = run_cli(["codex", "cli", "launch", "--help"], env=pty_env, cwd=fx.project)
    assert launch_help.returncode == 0, launch_help.stderr
    assert "--resume <SESSION_ID>" in launch_help.stdout, launch_help.stdout
    assert "--fork <SESSION_ID>" in launch_help.stdout, launch_help.stdout
    assert "--model <MODEL>" in launch_help.stdout, launch_help.stdout

    # Capabilities report exposes launch.control.resume and launch.control.fork as verified launch parameters.
    caps_proc = run_cli(["codex", "bindings"], env=pty_env, cwd=fx.project)
    assert caps_proc.returncode == 0, caps_proc.stderr
    caps = json.loads(caps_proc.stdout)["result"]
    assert caps["version_match"] is True
    for op_name, param in (
        ("launch.control.resume", "resume"),
        ("launch.control.fork", "fork"),
    ):
        entry = caps["interfaces"]["cli"][op_name]
        assert entry["implemented"] is True, (op_name, entry)
        assert entry["available"] is True, (op_name, entry)
        assert entry["command"] == "cli launch", (op_name, entry)
        assert entry["parameter"] == param, (op_name, entry)

    # Seed a persisted local session in the disposable CODEX_HOME via the local mock Responses endpoint.
    seed = fx.exec("resume-seed-prompt-742", ephemeral=False, json_output=True)
    assert seed.returncode == 0, (seed.returncode, seed.stderr, seed.stdout)
    seed_events = [json.loads(line) for line in seed.stdout.splitlines() if line.strip()]
    started = [ev for ev in seed_events if ev.get("type") == "thread.started"]
    assert len(started) == 1, seed_events
    seed_id = started[0]["thread_id"]
    assert UUID_RE.match(seed_id), seed_id
    assert len(fx.server.requests) == 1, len(fx.server.requests)
    assert not fx.server.unexpected_requests, fx.server.unexpected_requests

    trace_file = trace_arg if trace_arg is not None else fx.root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    # Real isolated PTY handoff: --resume <SEED_ID> replays the seeded local session history.
    clean_resume, alive_resume, _ = run_pty_launch(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "launch",
            "--resume",
            seed_id,
            "--",
            "--no-daemon",
            "--no-alt-screen",
        ],
        env=pty_env,
        cwd=fx.project,
        expect_bytes=(f"OpenAI Codex (v{REVISION})".encode(), b"resume-seed-prompt-742"),
    )
    assert alive_resume, clean_resume[-500:]
    assert f"OpenAI Codex (v{REVISION})" in clean_resume, clean_resume[-500:]
    assert "resume-seed-prompt-742" in clean_resume, clean_resume[-500:]
    assert len(fx.server.requests) == 1, "resume handoff without prompt must not send a model request"

    # Real isolated PTY handoff: --fork <SEED_ID> composed with --model replays seeded history under new model.
    clean_fork, alive_fork, _ = run_pty_launch(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "launch",
            "--fork",
            seed_id,
            "--model",
            "gpt-fork-probe",
            "--",
            "--no-daemon",
            "--no-alt-screen",
        ],
        env=pty_env,
        cwd=fx.project,
        expect_bytes=(f"OpenAI Codex (v{REVISION})".encode(), b"gpt-fork-probe", b"resume-seed-prompt-742"),
    )
    assert alive_fork, clean_fork[-500:]
    assert f"OpenAI Codex (v{REVISION})" in clean_fork, clean_fork[-500:]
    assert "gpt-fork-probe" in clean_fork, clean_fork[-500:]
    assert "resume-seed-prompt-742" in clean_fork, clean_fork[-500:]
    assert len(fx.server.requests) == 1, "fork handoff without prompt must not send a model request"
    assert not fx.server.unexpected_requests, fx.server.unexpected_requests

    # Missing session UUID hands off to Codex and preserves native error output and non-zero exit status.
    missing_id = "00000000-0000-7000-8000-000000000000"
    for flag in ("--resume", "--fork"):
        missing_clean, missing_alive, missing_rc = run_pty_launch(
            [
                "codex",
                "cli",
                "launch",
                flag,
                missing_id,
                "--",
                "--no-daemon",
                "--no-alt-screen",
            ],
            env=pty_env,
            cwd=fx.project,
            expect_bytes=(),
            wait_for_exit=True,
        )
        assert not missing_alive, (flag, missing_clean[-500:])
        assert missing_rc is not None and missing_rc != 0, (flag, missing_rc, missing_clean[-500:])
        assert missing_id in missing_clean, (flag, missing_clean[-500:])

    lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
    assert (
        dict(
            harness="codex",
            namespace="cli", binding="launch.interactive",
            implementation="cli",
            outcome="handoff_requested",
            controls=["launch.control.resume"],
        )
        in lines
    ), lines
    assert (
        dict(
            harness="codex",
            namespace="cli", binding="launch.interactive",
            implementation="cli",
            outcome="handoff_requested",
            controls=["launch.control.model", "launch.control.fork"],
        )
        in lines
    ), lines
