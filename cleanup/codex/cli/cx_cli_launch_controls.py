"""Cleanup check for Codex CLI interactive launch controls: isolated flags, positive effect proof, no config/project residue, no cross-launch leak."""

MEMBERS = [
    "launch.interactive",
    "launch.control.model",
    "launch.control.approval_policy",
    "launch.control.effort",
    "launch.control.sandbox",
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
from codex_fixture import CodexFixture, DEFAULT_MODEL  # noqa: E402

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


def assert_clean(fx: CodexFixture, baseline_cfg: dict, baseline_proj: dict[Path, bytes | None]) -> None:
    cfg_after = non_tui_config(fx.codex_home / "config.toml")
    assert cfg_after == baseline_cfg, f"config.toml non-tui state mutated: {cfg_after}"
    proj_after = snapshot_tree(fx.project)
    assert proj_after == baseline_proj, f"project residue detected: {proj_after}"
    assert not (fx.project / ".codex").exists(), "unexpected .codex directory in project"
    assert not (fx.codex_home / "auth.json").exists(), "unexpected auth.json created"
    assert not fx.server.unexpected_requests, f"unexpected HTTP requests: {fx.server.unexpected_requests}"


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


def run_pty_prompt(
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
        assert matched, f"PTY prompt {prompt_token!r} not met within {timeout}s; tail={text[-600:]!r}"
        assert alive, f"launched child exited prematurely; tail={text[-600:]!r}"
        assert len(matched_reqs) == 1, (prompt_token, len(matched_reqs))
        return text, matched_reqs[0]
    finally:
        if proc is not None:
            terminate_pg(proc, signal.SIGKILL)
        if slave >= 0:
            os.close(slave)
        os.close(master)


def run_pty_status(
    args: list[str],
    *,
    env: dict[str, str],
    cwd: Path,
    expect_pattern: bytes,
    kill_sig: int = signal.SIGTERM,
    timeout: float = 15.0,
) -> str:
    compiled = re.compile(expect_pattern)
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
        stage = 0
        stage_at = None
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
                clean = ANSI_RE.sub(b"", bytes(output))
                if stage == 0 and b"OpenAI Codex" in clean and b"Ask Codex" in clean:
                    stage = 1
                    stage_at = time.monotonic()
                if stage in (1, 2, 3) and b"Session status" in clean:
                    os.write(master, b"\x1b[C")
                    stage = 4
                    stage_at = time.monotonic()
                if stage >= 4 and compiled.search(clean):
                    matched = True
                    break
            elif proc.poll() is not None:
                break
            now = time.monotonic()
            clean = ANSI_RE.sub(b"", bytes(output))
            if stage == 1 and stage_at is not None and now - stage_at >= 0.4:
                os.write(master, b"/status")
                stage = 2
                stage_at = now
            elif stage == 2 and stage_at is not None and now - stage_at >= 0.35:
                if b"/status" in clean:
                    os.write(master, b"\r")
                    stage = 3
                    stage_at = now
                elif now - stage_at >= 0.8:
                    os.write(master, b"/status")
                    stage_at = now
            elif stage == 3 and stage_at is not None and now - stage_at >= 0.5:
                os.write(master, b"\r")
                stage_at = now
        alive = proc.poll() is None
        terminate_pg(proc, kill_sig)
        text = ANSI_RE.sub(b"", bytes(output)).decode("utf-8", errors="replace")
        assert matched, f"/status pattern {expect_pattern!r} not observed; tail={text[-800:]!r}"
        assert alive, f"launched child exited prematurely; tail={text[-800:]!r}"
        return text
    finally:
        if proc is not None:
            terminate_pg(proc, signal.SIGKILL)
        if slave >= 0:
            os.close(slave)
        os.close(master)


with CodexFixture(default_text="cx-launch-ctrl-ok", model=DEFAULT_MODEL) as fx:
    cfg_path = fx.codex_home / "config.toml"
    cfg_text = (
        'model_reasoning_effort = "medium"\n'
        'sandbox_mode = "workspace-write"\n'
        + cfg_path.read_text(encoding="utf-8").replace(
            'approval_policy = "never"',
            'approval_policy = "on-request"',
        )
        + f'\n[projects.{json.dumps(str(fx.project))}]\ntrust_level = "trusted"\n'
    )
    cfg_path.write_text(cfg_text, encoding="utf-8")

    baseline_cfg = non_tui_config(cfg_path)
    baseline_proj = snapshot_tree(fx.project)
    env = dict(fx.env, TERM="xterm-256color")

    trace_file = trace_arg if trace_arg is not None else fx.root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    # 1. Baseline launch.interactive without control flags (SIGTERM).
    out_plain, req_plain = run_pty_prompt(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "launch",
            "--",
            "--no-daemon",
            "--no-alt-screen",
            "plain-launch-001",
        ],
        env=env,
        cwd=fx.project,
        server=fx.server,
        prompt_token="plain-launch-001",
        expect_bytes=(b"OpenAI Codex", b"cx-launch-ctrl-ok"),
        kill_sig=signal.SIGTERM,
    )
    assert req_plain.body.get("model") == DEFAULT_MODEL, req_plain.body
    assert req_plain.body.get("reasoning", {}).get("effort") == "medium", req_plain.body
    assert DEFAULT_MODEL in out_plain
    assert_clean(fx, baseline_cfg, baseline_proj)

    # 2. launch.control.model alone (SIGTERM) + untraced fresh launch verification (SIGKILL).
    out_model, req_model = run_pty_prompt(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "launch",
            "--model",
            "gpt-local-probe",
            "--",
            "--no-daemon",
            "--no-alt-screen",
            "model-probe-101",
        ],
        env=env,
        cwd=fx.project,
        server=fx.server,
        prompt_token="model-probe-101",
        expect_bytes=(b"gpt-local-probe", b"cx-launch-ctrl-ok"),
        kill_sig=signal.SIGTERM,
    )
    assert req_model.body.get("model") == "gpt-local-probe", req_model.body
    assert "gpt-local-probe" in out_model
    assert_clean(fx, baseline_cfg, baseline_proj)

    out_after_model, req_after_model = run_pty_prompt(
        ["codex", "cli", "launch", "--", "--no-daemon", "--no-alt-screen", "after-model-102"],
        env=env,
        cwd=fx.project,
        server=fx.server,
        prompt_token="after-model-102",
        expect_bytes=(DEFAULT_MODEL.encode(), b"cx-launch-ctrl-ok"),
        kill_sig=signal.SIGKILL,
    )
    assert req_after_model.body.get("model") == DEFAULT_MODEL, req_after_model.body
    assert "gpt-local-probe" not in out_after_model
    assert_clean(fx, baseline_cfg, baseline_proj)

    # 3. launch.control.effort alone (SIGKILL) + untraced fresh launch verification (SIGTERM).
    out_effort, req_effort = run_pty_prompt(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "launch",
            "--effort",
            "xhigh",
            "--",
            "--no-daemon",
            "--no-alt-screen",
            "effort-probe-201",
        ],
        env=env,
        cwd=fx.project,
        server=fx.server,
        prompt_token="effort-probe-201",
        expect_bytes=(f"{DEFAULT_MODEL} xhigh".encode(), b"cx-launch-ctrl-ok"),
        kill_sig=signal.SIGKILL,
    )
    assert req_effort.body.get("reasoning", {}).get("effort") == "xhigh", req_effort.body
    assert f"{DEFAULT_MODEL} xhigh" in out_effort
    assert_clean(fx, baseline_cfg, baseline_proj)

    out_after_effort, req_after_effort = run_pty_prompt(
        ["codex", "cli", "launch", "--", "--no-daemon", "--no-alt-screen", "after-effort-202"],
        env=env,
        cwd=fx.project,
        server=fx.server,
        prompt_token="after-effort-202",
        expect_bytes=(f"{DEFAULT_MODEL} medium".encode(), b"cx-launch-ctrl-ok"),
        kill_sig=signal.SIGTERM,
    )
    assert req_after_effort.body.get("reasoning", {}).get("effort") == "medium", req_after_effort.body
    assert "xhigh" not in out_after_effort
    assert_clean(fx, baseline_cfg, baseline_proj)

    # 4. launch.control.sandbox alone (SIGTERM) + untraced fresh /status verification (SIGKILL).
    fx.server.clear_requests()
    run_pty_status(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "launch",
            "--sandbox",
            "read-only",
            "--",
            "--no-daemon",
            "--no-alt-screen",
        ],
        env=env,
        cwd=fx.project,
        expect_pattern=rb"Permissions:\s*Read\s*Only\s*\(Ask\s*for\s*approval\)",
        kill_sig=signal.SIGTERM,
    )
    assert fx.server.requests == []
    assert_clean(fx, baseline_cfg, baseline_proj)

    run_pty_status(
        ["codex", "cli", "launch", "--", "--no-daemon", "--no-alt-screen"],
        env=env,
        cwd=fx.project,
        expect_pattern=rb"Permissions:\s*Workspace\s*\(Ask\s*for\s*approval\)",
        kill_sig=signal.SIGKILL,
    )
    assert_clean(fx, baseline_cfg, baseline_proj)

    # 5. launch.control.approval_policy alone (SIGKILL) + untraced fresh /status verification (SIGTERM).
    run_pty_status(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "launch",
            "--approval-policy",
            "never",
            "--",
            "--no-daemon",
            "--no-alt-screen",
        ],
        env=env,
        cwd=fx.project,
        expect_pattern=rb"Permissions:\s*Custom\s*\(workspace,\s*never\)",
        kill_sig=signal.SIGKILL,
    )
    assert fx.server.requests == []
    assert_clean(fx, baseline_cfg, baseline_proj)

    run_pty_status(
        ["codex", "cli", "launch", "--", "--no-daemon", "--no-alt-screen"],
        env=env,
        cwd=fx.project,
        expect_pattern=rb"Permissions:\s*Workspace\s*\(Ask\s*for\s*approval\)",
        kill_sig=signal.SIGTERM,
    )
    assert_clean(fx, baseline_cfg, baseline_proj)

    # 6. Verify trace receipts reflect individual invocations with no bundled controls.
    trace_records = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
    assert len(trace_records) == 5, trace_records
    for expected_controls in (
        [],
        ["launch.control.model"],
        ["launch.control.effort"],
        ["launch.control.sandbox"],
        ["launch.control.approval_policy"],
    ):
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
