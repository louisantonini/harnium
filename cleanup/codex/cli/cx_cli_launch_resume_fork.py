"""Cleanup check for Codex CLI launch resume and fork: no collateral peer/source mutation, clean teardown on disconnect/SIGKILL, fresh launch works."""

MEMBERS = [
    "launch.control.resume",
    "launch.control.fork",
]

import fcntl
import json
import os
from pathlib import Path
import pty
import re
import select
import signal
import struct
import subprocess
import sys
import termios
import time

sys.dont_write_bytecode = True
REPO_ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO_ROOT / "conformance" / "codex"))
import codex_fixture as fx_mod

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None

ANSI_RE = re.compile(rb"\x1b\[[0-9;?]*[a-zA-Z]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)")


def run_cli(args, *, env, cwd, timeout=30):
    return subprocess.run(
        [binary, *args],
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        timeout=timeout,
        capture_output=True,
        text=True,
    )


def rollout_files(codex_home: Path) -> dict[Path, bytes]:
    files = {}
    for sub in ("sessions", "archived_sessions"):
        d = codex_home / sub
        if d.exists():
            for p in d.rglob("*"):
                if p.is_file():
                    files[p.relative_to(codex_home)] = p.read_bytes()
    return files


def run_pty_launch(args, *, env, cwd, expect_bytes, kill_sig=signal.SIGTERM, timeout=10.0):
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
        while time.monotonic() < deadline and proc.poll() is None:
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
                if all(marker in clean for marker in expect_bytes):
                    break
        if proc.poll() is None:
            os.killpg(proc.pid, kill_sig)
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait(timeout=3)
        return ANSI_RE.sub(b"", bytes(output)).decode("utf-8", errors="replace")
    finally:
        if slave >= 0:
            os.close(slave)
        os.close(master)


with fx_mod.CodexFixture(default_text="cx-cli-launch-rf-ok") as fx:
    trace_file = trace_arg if trace_arg is not None else fx.root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    env = dict(fx.env)
    env["TERM"] = "xterm-256color"

    # Create persistent peer and target threads.
    res_peer = run_cli(
        ["codex", f"--trace={trace_file}", "cli", "exec", "--skip-git-repo-check", "--strict-config", "peer-init"],
        env=env,
        cwd=fx.project,
    )
    assert res_peer.returncode == 0, res_peer.stderr
    peer_tid = json.loads(res_peer.stdout)["result"]["thread_id"]

    res_target = run_cli(
        ["codex", f"--trace={trace_file}", "cli", "exec", "--skip-git-repo-check", "--strict-config", "target-init"],
        env=env,
        cwd=fx.project,
    )
    assert res_target.returncode == 0, res_target.stderr
    target_tid = json.loads(res_target.stdout)["result"]["thread_id"]

    rollouts_before = rollout_files(fx.codex_home)
    peer_rollouts = {k: v for k, v in rollouts_before.items() if peer_tid in str(k)}
    target_rollouts = {k: v for k, v in rollouts_before.items() if target_tid in str(k)}
    assert peer_rollouts and target_rollouts

    # 1. cli launch --resume <target_tid>, then SIGTERM: peer rollout must remain untouched.
    run_pty_launch(
        ["codex", f"--trace={trace_file}", "cli", "launch", "--resume", target_tid],
        env=env,
        cwd=fx.project,
        expect_bytes=[b"OpenAI Codex"],
        kill_sig=signal.SIGTERM,
    )
    rollouts_after_resume = rollout_files(fx.codex_home)
    for k, v in peer_rollouts.items():
        assert rollouts_after_resume.get(k) == v, f"peer rollout {k} mutated by cli launch --resume"

    # 2. cli launch --fork <target_tid>, then SIGKILL: both peer and source target rollouts remain untouched.
    run_pty_launch(
        ["codex", f"--trace={trace_file}", "cli", "launch", "--fork", target_tid],
        env=env,
        cwd=fx.project,
        expect_bytes=[b"OpenAI Codex"],
        kill_sig=signal.SIGKILL,
    )
    rollouts_after_fork = rollout_files(fx.codex_home)
    for k, v in peer_rollouts.items():
        assert rollouts_after_fork.get(k) == v, f"peer rollout {k} mutated by cli launch --fork"
    for k, v in target_rollouts.items():
        assert rollouts_after_fork.get(k) == v, f"source rollout {k} mutated by cli launch --fork"

    # 3. Fresh cli launch without --resume or --fork starts cleanly.
    out_fresh = run_pty_launch(
        ["codex", f"--trace={trace_file}", "cli", "launch"],
        env=env,
        cwd=fx.project,
        expect_bytes=[b"OpenAI Codex"],
        kill_sig=signal.SIGTERM,
    )
    assert "OpenAI Codex" in out_fresh

    trace_lines = [line for line in trace_file.read_text().splitlines() if line.strip()]
    assert trace_lines, "expected trace receipts"
    for line in trace_lines:
        json.loads(line)
