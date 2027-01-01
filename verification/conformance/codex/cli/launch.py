"""Scoped Codex harness verification: trace and PTY launch handoff."""

MEMBERS = ['launch.control.no_alt_screen', 'launch.control.model', 'launch.interactive']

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
import tempfile
import termios
import time

REVISION = os.environ["HARNCTL_TARGET_REVISION"]

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None

ANSI_RE = re.compile(rb"\x1b\[[0-9;?]*[a-zA-Z]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)")


def run_pty_launch(args, *, env, cwd, expect_bytes, type_after=None, timeout=10.0):
    """Run harnctl codex cli launch in a disposable PTY and return cleaned terminal output."""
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
        typed = False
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
                    if type_after is None:
                        break
                    if not typed:
                        os.write(master, type_after)
                        typed = True
                    elif type_after in clean:
                        break
        alive = proc.poll() is None
        if alive:
            proc.terminate()
            # Waiting with unread PTY output can block exit on macOS.
            os.close(master)
            master = -1
            try:
                proc.wait(2)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
        clean = ANSI_RE.sub(b"", bytes(output)).decode("utf-8", errors="replace")
        return clean, alive
    finally:
        if slave >= 0:
            os.close(slave)
        if master >= 0:
            os.close(master)


# Real Codex CLI trace and disposable isolated PTY launch handoff.
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp).resolve()
    home = root / "home"
    codex_home = root / "codex_home"
    proj = root / "proj"
    tmpdir = root / "tmp"
    for p in (home, codex_home, proj, tmpdir):
        p.mkdir()

    # Local-only offline mock provider: requires_openai_auth=false avoids any login/OAuth flow,
    # dead loopback base_url guarantees no external traffic, and no prompt is submitted.
    (codex_home / "config.toml").write_text(
        f"""
model_provider = "local_mock"
model = "default-local-model"
check_for_update_on_startup = false

[analytics]
enabled = false

[feedback]
enabled = false

[model_providers.local_mock]
name = "Local Mock"
base_url = "http://127.0.0.1:1/v1"
requires_openai_auth = false

[projects."{proj}"]
trust_level = "trusted"
"""
    )

    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        TMPDIR=str(tmpdir),
        CODEX_HOME=str(codex_home),
        TERM="xterm-256color",
    )

    trace_file = trace_arg if trace_arg is not None else root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)
    # Real Codex interactive launch handoff in a disposable PTY (default model + input echo, no Enter).
    clean, alive = run_pty_launch(
        ["codex", f"--trace={trace_file}", "cli", "launch", "--", "--no-daemon"],
        env=env,
        cwd=proj,
        expect_bytes=(f"OpenAI Codex (v{REVISION})".encode(), b"default-local-model"),
        type_after=b"lavender",
    )
    assert alive, clean[-300:]
    assert f"OpenAI Codex (v{REVISION})" in clean, clean[-300:]
    assert "default-local-model" in clean, clean[-300:]
    assert "lavender" in clean, clean[-300:]

    # Real Codex interactive launch with guarded --model overrides default-local-model in PTY TUI.
    clean_model, alive_model = run_pty_launch(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "launch",
            "--model",
            "gpt-local-probe",
            "--no-alt-screen",
            "--",
            "--no-daemon",
        ],
        env=env,
        cwd=proj,
        expect_bytes=(f"OpenAI Codex (v{REVISION})".encode(), b"gpt-local-probe"),
    )
    assert alive_model, clean_model[-300:]
    assert f"OpenAI Codex (v{REVISION})" in clean_model, clean_model[-300:]
    assert "gpt-local-probe" in clean_model, clean_model[-300:]

    lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
    assert (
        dict(
            harness="codex", namespace="cli", binding="launch.interactive",

            outcome="handoff_requested",
            controls=[],
        )
        in lines
    )
    assert (
        dict(
            harness="codex", namespace="cli", binding="launch.interactive",

            outcome="handoff_requested",
            controls=["launch.control.no_alt_screen", "launch.control.model"],
        )
        in lines
    )
