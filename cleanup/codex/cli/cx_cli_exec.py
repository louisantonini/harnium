"""Cleanup check for Codex CLI exec, instructions, and exec resume: no residue, no collateral peer mutation, clean recovery after abrupt termination."""

MEMBERS = [
    "launch.exec",
    "launch.exec.instructions",
    "launch.exec.instructions-file",
    "exec.control.resume",
]

import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import time

sys.dont_write_bytecode = True
REPO_ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO_ROOT / "conformance" / "codex"))
import codex_fixture as fx_mod

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None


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


with fx_mod.CodexFixture(default_text="cx-cli-exec-ok") as fx:
    trace_file = trace_arg if trace_arg is not None else fx.root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    config_before = (fx.codex_home / "config.toml").read_bytes()
    proj_before = set(fx.project.rglob("*"))

    # 1. Ephemeral launch.exec leaves no session rollout files and no project files.
    res_eph = run_cli(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "--sandbox",
            "read-only",
            "ephemeral-probe",
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert res_eph.returncode == 0, res_eph.stderr
    assert rollout_files(fx.codex_home) == {}, f"ephemeral exec left rollouts: {rollout_files(fx.codex_home).keys()}"
    assert set(fx.project.rglob("*")) == proj_before
    assert (fx.codex_home / "config.toml").read_bytes() == config_before

    # 2. Instructions and instructions-file leave no temp/config residue and do not leak to subsequent exec.
    instr_file = fx.root / "custom_instr.txt"
    instr_file.write_text("UNIQUE_CLEANUP_FILE_INSTR_MARKER")

    res_instr = run_cli(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "--instructions",
            "UNIQUE_CLEANUP_INLINE_INSTR_MARKER",
            "instr-probe-1",
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert res_instr.returncode == 0, res_instr.stderr

    res_instr_file = run_cli(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "--instructions-file",
            str(instr_file),
            "instr-probe-2",
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert res_instr_file.returncode == 0, res_instr_file.stderr
    assert (fx.codex_home / "config.toml").read_bytes() == config_before
    assert rollout_files(fx.codex_home) == {}

    # Subsequent exec without instructions must not receive previous instruction markers.
    req_count_before = len(fx.server.requests)
    res_plain = run_cli(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "plain-probe",
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert res_plain.returncode == 0, res_plain.stderr
    plain_reqs = str(fx.server.requests[req_count_before:])
    assert "UNIQUE_CLEANUP_INLINE_INSTR_MARKER" not in plain_reqs
    assert "UNIQUE_CLEANUP_FILE_INSTR_MARKER" not in plain_reqs

    # 3. Persistent peer and target threads: exec.control.resume must not mutate peer rollout.
    res_peer = run_cli(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "exec",
            "--skip-git-repo-check",
            "--strict-config",
            "peer-thread-init",
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert res_peer.returncode == 0, res_peer.stderr
    peer_tid = json.loads(res_peer.stdout)["result"]["thread_id"]
    rollouts_after_peer = rollout_files(fx.codex_home)
    peer_rollouts = {k: v for k, v in rollouts_after_peer.items() if peer_tid in str(k)}
    assert peer_rollouts, f"expected peer rollout for {peer_tid}"

    res_target = run_cli(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "exec",
            "--skip-git-repo-check",
            "--strict-config",
            "target-thread-init",
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert res_target.returncode == 0, res_target.stderr
    target_tid = json.loads(res_target.stdout)["result"]["thread_id"]
    assert target_tid != peer_tid

    res_resume = run_cli(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "exec",
            "--resume",
            target_tid,
            "--skip-git-repo-check",
            "--strict-config",
            "target-thread-resumed",
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert res_resume.returncode == 0, res_resume.stderr
    assert json.loads(res_resume.stdout)["result"]["thread_id"] == target_tid

    rollouts_after_resume = rollout_files(fx.codex_home)
    for k, v in peer_rollouts.items():
        assert rollouts_after_resume.get(k) == v, f"peer rollout {k} was mutated by resuming {target_tid}"

    # 4. Abrupt termination (SIGKILL) of an owned cli exec process must not break a fresh exec.
    proc = subprocess.Popen(
        [
            binary,
            "codex",
            f"--trace={trace_file}",
            "cli",
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "abrupt-kill-probe",
        ],
        cwd=fx.project,
        env=fx.env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        start_new_session=True,
    )
    time.sleep(0.2)
    if proc.poll() is None:
        os.killpg(proc.pid, signal.SIGKILL)
        proc.wait(timeout=5)

    res_after_kill = run_cli(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "fresh-after-kill",
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert res_after_kill.returncode == 0, res_after_kill.stderr
    assert json.loads(res_after_kill.stdout)["result"]["status"] == "completed"

    # Verify trace receipts are valid JSONL.
    trace_lines = [line for line in trace_file.read_text().splitlines() if line.strip()]
    assert trace_lines, "expected trace receipts"
    for line in trace_lines:
        json.loads(line)
