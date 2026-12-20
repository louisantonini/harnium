"""Cleanup check for Codex CLI launch resume and fork: positive application proof, no collateral peer/source mutation, clean teardown on SIGTERM/SIGKILL."""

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
import tomllib

sys.dont_write_bytecode = True
REPO_ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO_ROOT / "conformance" / "codex"))
import codex_fixture as fx_mod  # noqa: E402

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None

ANSI_RE = re.compile(rb"\x1b\[[0-9;?]*[a-zA-Z]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)")


def snapshot_tree(root: Path) -> dict[Path, bytes | None]:
    return {
        p.relative_to(root): (p.read_bytes() if p.is_file() else None)
        for p in sorted(root.rglob("*"))
    }


def non_tui_config(config_path: Path) -> dict:
    data = tomllib.loads(config_path.read_text(encoding="utf-8"))
    return {k: v for k, v in data.items() if k != "tui"}


def rollout_files(codex_home: Path) -> dict[Path, bytes]:
    files = {}
    for sub in ("sessions", "archived_sessions"):
        d = codex_home / sub
        if d.exists():
            for p in d.rglob("*"):
                if p.is_file():
                    files[p.relative_to(codex_home)] = p.read_bytes()
    return files


def terminate_pg(proc: subprocess.Popen, sig: int) -> None:
    if proc.poll() is not None:
        return
    try:
        os.killpg(proc.pid, sig)
    except ProcessLookupError:
        return
    try:
        proc.wait(timeout=3)
    except subprocess.TimeoutExpired:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        proc.wait(timeout=3)


def assert_clean(fx: fx_mod.CodexFixture, baseline_cfg: dict, baseline_proj: dict[Path, bytes | None]) -> None:
    cfg_after = non_tui_config(fx.codex_home / "config.toml")
    assert cfg_after == baseline_cfg, f"config.toml non-tui state mutated: {cfg_after}"
    assert snapshot_tree(fx.project) == baseline_proj, "project directory mutated"
    assert not (fx.project / ".codex").exists(), "unexpected .codex directory in project"
    assert not (fx.codex_home / "auth.json").exists(), "unexpected auth.json created"
    assert not fx.server.unexpected_requests, f"unexpected HTTP requests: {fx.server.unexpected_requests}"


def run_pty_launch(
    args: list[str],
    *,
    env: dict[str, str],
    cwd: Path,
    server,
    prompt_token: str,
    expect_bytes: tuple[bytes, ...],
    kill_sig: int = signal.SIGTERM,
    timeout: float = 15.0,
) -> tuple[str, object]:
    server.clear_requests()
    master, slave = pty.openpty()
    proc = None
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
        proc = subprocess.Popen(
            [str(binary), *args],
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
        matched_reqs = []
        matched = False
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
            elif proc.poll() is not None:
                break
            clean = ANSI_RE.sub(b"", bytes(output))
            matched_reqs = [
                r for r in server.requests if any(t == prompt_token for t in r.input_texts(role="user"))
            ]
            if matched_reqs and all(m in clean for m in expect_bytes):
                matched = True
                break
        alive = proc.poll() is None
        terminate_pg(proc, kill_sig)
        text = ANSI_RE.sub(b"", bytes(output)).decode("utf-8", errors="replace")
        assert matched, f"PTY launch {prompt_token!r} not met within {timeout}s; tail={text[-800:]!r}"
        assert alive, f"launched child exited prematurely; tail={text[-800:]!r}"
        assert len(matched_reqs) == 1, (prompt_token, len(matched_reqs))
        return text, matched_reqs[0]
    finally:
        if proc is not None:
            terminate_pg(proc, signal.SIGKILL)
        if slave >= 0:
            os.close(slave)
        os.close(master)


with fx_mod.CodexFixture(default_text="cx-cli-launch-rf-ok") as fx:
    cfg_path = fx.codex_home / "config.toml"
    with cfg_path.open("a", encoding="utf-8") as fh:
        fh.write(f'\n[projects.{json.dumps(str(fx.project))}]\ntrust_level = "trusted"\n')
    baseline_cfg = non_tui_config(cfg_path)
    baseline_proj = snapshot_tree(fx.project)

    trace_file = trace_arg if trace_arg is not None else fx.root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    env = dict(fx.env, TERM="xterm-256color")

    # Seed persistent peer and target sessions via untraced native exec setup.
    fx.server.queue_text("rf-peer-reply-319")
    res_peer = fx.exec("rf-peer-prompt-319", ephemeral=False, json_output=True)
    assert res_peer.returncode == 0, res_peer.stderr
    peer_tid = [json.loads(line) for line in res_peer.stdout.splitlines() if line.strip()][0]["thread_id"]

    fx.server.queue_text("rf-target-reply-742")
    res_target = fx.exec("rf-target-prompt-742", ephemeral=False, json_output=True)
    assert res_target.returncode == 0, res_target.stderr
    target_tid = [json.loads(line) for line in res_target.stdout.splitlines() if line.strip()][0]["thread_id"]
    assert peer_tid != target_tid

    rollouts_before = rollout_files(fx.codex_home)
    peer_rollouts = {k: v for k, v in rollouts_before.items() if peer_tid in str(k)}
    target_rollouts = {k: v for k, v in rollouts_before.items() if target_tid in str(k)}
    assert peer_rollouts and target_rollouts

    # 1. cli launch --resume <target_tid> with follow-up turn, then SIGTERM:
    #    proves target history is resumed on TUI and wire, while peer rollout stays untouched.
    fx.server.queue_text("rf-resume-reply-555")
    out_resume, req_resume = run_pty_launch(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "launch",
            "--resume",
            target_tid,
            "--",
            "--no-daemon",
            "--no-alt-screen",
            "rf-resume-followup-555",
        ],
        env=env,
        cwd=fx.project,
        server=fx.server,
        prompt_token="rf-resume-followup-555",
        expect_bytes=(b"OpenAI Codex", b"rf-target-prompt-742", b"rf-resume-reply-555"),
        kill_sig=signal.SIGTERM,
    )
    resume_inputs = req_resume.input_texts()
    assert any("rf-target-prompt-742" in t for t in resume_inputs), resume_inputs
    assert any("rf-resume-followup-555" in t for t in resume_inputs), resume_inputs
    assert not any("rf-peer-prompt-319" in t for t in resume_inputs), resume_inputs
    assert "rf-peer-prompt-319" not in out_resume

    rollouts_after_resume = rollout_files(fx.codex_home)
    for k, v in peer_rollouts.items():
        assert rollouts_after_resume.get(k) == v, f"peer rollout {k} mutated by cli launch --resume"
    assert any(rollouts_after_resume.get(k) != v for k, v in target_rollouts.items()), (
        "target rollout did not record resumed turn"
    )
    assert_clean(fx, baseline_cfg, baseline_proj)

    # 2. cli launch --fork <target_tid> with follow-up turn, then SIGKILL:
    #    proves fork creates a new thread with target history while both peer and source rollouts remain untouched.
    rollouts_before_fork = rollout_files(fx.codex_home)
    target_rollouts_before_fork = {k: v for k, v in rollouts_before_fork.items() if target_tid in str(k)}
    fx.server.queue_text("rf-fork-reply-888")
    out_fork, req_fork = run_pty_launch(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "launch",
            "--fork",
            target_tid,
            "--",
            "--no-daemon",
            "--no-alt-screen",
            "rf-fork-followup-888",
        ],
        env=env,
        cwd=fx.project,
        server=fx.server,
        prompt_token="rf-fork-followup-888",
        expect_bytes=(
            b"Thread forked from",
            target_tid.encode(),
            b"rf-target-prompt-742",
            b"rf-fork-reply-888",
        ),
        kill_sig=signal.SIGKILL,
    )
    fork_inputs = req_fork.input_texts()
    assert any("rf-target-prompt-742" in t for t in fork_inputs), fork_inputs
    assert any("rf-fork-followup-888" in t for t in fork_inputs), fork_inputs
    assert not any("rf-peer-prompt-319" in t for t in fork_inputs), fork_inputs
    assert "rf-peer-prompt-319" not in out_fork

    rollouts_after_fork = rollout_files(fx.codex_home)
    for k, v in peer_rollouts.items():
        assert rollouts_after_fork.get(k) == v, f"peer rollout {k} mutated by cli launch --fork"
    for k, v in target_rollouts_before_fork.items():
        assert rollouts_after_fork.get(k) == v, f"source rollout {k} mutated by cli launch --fork"
    new_fork_rollouts = set(rollouts_after_fork) - set(rollouts_before_fork)
    assert new_fork_rollouts, "expected a new rollout file for forked session"
    assert_clean(fx, baseline_cfg, baseline_proj)

    # 3. Untraced fresh cli launch without --resume or --fork starts cleanly with no leaked thread context.
    fx.server.queue_text("rf-fresh-reply-999")
    out_fresh, req_fresh = run_pty_launch(
        ["codex", "cli", "launch", "--", "--no-daemon", "--no-alt-screen", "rf-fresh-probe-999"],
        env=env,
        cwd=fx.project,
        server=fx.server,
        prompt_token="rf-fresh-probe-999",
        expect_bytes=(b"OpenAI Codex", b"rf-fresh-reply-999"),
        kill_sig=signal.SIGTERM,
    )
    fresh_inputs = "\n".join(req_fresh.input_texts())
    for leaked in ("rf-target-prompt-742", "rf-peer-prompt-319", "rf-resume-followup-555", "rf-fork-followup-888"):
        assert leaked not in fresh_inputs, f"leaked {leaked} into fresh launch"
        assert leaked not in out_fresh, f"leaked {leaked} into fresh launch TUI"
    assert_clean(fx, baseline_cfg, baseline_proj)

    # 4. Verify trace receipts reflect only the two requested controls, individually.
    trace_records = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
    assert len(trace_records) == 2, trace_records
    for expected_controls in (["launch.control.resume"], ["launch.control.fork"]):
        assert (
            dict(
                harness="codex",
                namespace="cli",
                binding="launch.interactive",
                implementation="cli",
                outcome="handoff_requested",
                controls=expected_controls,
            )
            in trace_records
        ), (expected_controls, trace_records)
