"""Scoped Codex interactive launch --effort verification against an isolated fake endpoint."""

MEMBERS = ['launch.control.effort']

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

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from codex_fixture import CodexFixture, DEFAULT_MODEL  # noqa: E402

REVISION = os.environ["HARNCTL_TARGET_REVISION"]

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None

ANSI_RE = re.compile(rb"\x1b\[[0-9;?]*[a-zA-Z]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)")
EXPECTED_EFFORT_CHOICES = [
    "none",
    "minimal",
    "low",
    "medium",
    "high",
    "xhigh",
    "max",
    "ultra",
    "persistent",
]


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


def run_pty_until_request(args, *, env, cwd, server, prev_count, expect_bytes=(), timeout=15.0):
    """Run harnctl codex cli launch in a disposable PTY until the fake endpoint captures a request."""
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
            elif proc.poll() is not None:
                break
            clean_bytes = ANSI_RE.sub(b"", bytes(output))
            if len(server.requests) > prev_count and all(m in clean_bytes for m in expect_bytes):
                break
        alive = proc.poll() is None
        if alive:
            proc.terminate()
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
        os.close(master)


# 1. Real Codex isolated PTY launch with --effort against local fake Responses endpoint.
with CodexFixture(default_text="effort-reply-ok", model=DEFAULT_MODEL) as fx:
    with (fx.codex_home / "config.toml").open("a", encoding="utf-8") as fh:
        fh.write(
            f'\nmodel_reasoning_effort = "medium"\n\n'
            f'[projects."{fx.project}"]\ntrust_level = "trusted"\n'
        )

    pty_env = dict(fx.env)
    pty_env["TERM"] = "xterm-256color"

    # Launch help advertises --effort <LEVEL> and typed choices.
    launch_help = run_cli(["codex", "cli", "launch", "--help"], env=pty_env, cwd=fx.project)
    assert launch_help.returncode == 0, launch_help.stderr
    assert "--effort <LEVEL>" in launch_help.stdout, launch_help.stdout
    for level in EXPECTED_EFFORT_CHOICES:
        assert level in launch_help.stdout, (level, launch_help.stdout)

    # Capabilities report exposes launch.control.effort as verified launch parameter with typed choices.
    caps_proc = run_cli(["codex", "bindings"], env=pty_env, cwd=fx.project)
    assert caps_proc.returncode == 0, caps_proc.stderr
    caps = json.loads(caps_proc.stdout)["result"]
    assert caps["version_match"] is True
    effort_ref = caps["interfaces"]["cli"]["launch.control.effort"]
    assert effort_ref["implemented"] is True, effort_ref
    assert effort_ref["available"] is True, effort_ref
    assert effort_ref["command"] == "cli launch", effort_ref
    assert effort_ref["parameter"] == "effort", effort_ref
    launch_inputs = {
        item["name"]: item
        for item in caps["interfaces"]["cli"]["launch.interactive"]["contract"]["inputs"]
    }
    assert launch_inputs["effort"]["choices"] == EXPECTED_EFFORT_CHOICES, launch_inputs["effort"]

    trace_file = trace_arg if trace_arg is not None else fx.root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    # Override config default ("medium") with --effort high and confirm wire reasoning.effort.
    fx.server.clear_requests()
    clean_high, _ = run_pty_until_request(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "launch",
            "--effort",
            "high",
            "--",
            "--no-daemon",
            "--no-alt-screen",
            "effort-probe-high-101",
        ],
        env=pty_env,
        cwd=fx.project,
        server=fx.server,
        prev_count=0,
        expect_bytes=(b"effort-reply-ok",),
    )
    high_reqs = [
        r
        for r in fx.server.requests
        if "effort-probe-high-101" in r.input_texts(role="user")
    ]
    assert len(high_reqs) == 1, (len(high_reqs), len(fx.server.requests), clean_high[-500:])
    req_high = high_reqs[0]
    assert req_high.body.get("model") == DEFAULT_MODEL, req_high.body
    assert req_high.body.get("reasoning", {}).get("effort") == "high", req_high.body
    assert f"{DEFAULT_MODEL} high" in clean_high, clean_high[-500:]
    assert "authorization" not in req_high.headers, req_high.headers
    assert not (fx.codex_home / "auth.json").exists()

    # Compose --model with --effort low and confirm wire reasoning.effort changes to "low".
    fx.server.clear_requests()
    clean_low, _ = run_pty_until_request(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "launch",
            "--model",
            DEFAULT_MODEL,
            "--effort",
            "low",
            "--",
            "--no-daemon",
            "--no-alt-screen",
            "effort-probe-low-202",
        ],
        env=pty_env,
        cwd=fx.project,
        server=fx.server,
        prev_count=0,
        expect_bytes=(b"effort-reply-ok",),
    )
    low_reqs = [
        r
        for r in fx.server.requests
        if "effort-probe-low-202" in r.input_texts(role="user")
    ]
    assert len(low_reqs) == 1, (len(low_reqs), len(fx.server.requests), clean_low[-500:])
    req_low = low_reqs[0]
    assert req_low.body.get("model") == DEFAULT_MODEL, req_low.body
    assert req_low.body.get("reasoning", {}).get("effort") == "low", req_low.body
    assert f"{DEFAULT_MODEL} low" in clean_low, clean_low[-500:]

    # Verify xhigh also propagates cleanly over the wire.
    fx.server.clear_requests()
    clean_xhigh, _ = run_pty_until_request(
        [
            "codex",
            "cli",
            "launch",
            "--effort",
            "xhigh",
            "--",
            "--no-daemon",
            "--no-alt-screen",
            "effort-probe-xhigh-303",
        ],
        env=pty_env,
        cwd=fx.project,
        server=fx.server,
        prev_count=0,
        expect_bytes=(b"effort-reply-ok",),
    )
    xhigh_reqs = [
        r
        for r in fx.server.requests
        if "effort-probe-xhigh-303" in r.input_texts(role="user")
    ]
    assert len(xhigh_reqs) == 1, (len(xhigh_reqs), len(fx.server.requests), clean_xhigh[-500:])
    req_xhigh = xhigh_reqs[0]
    assert req_xhigh.body.get("reasoning", {}).get("effort") == "xhigh", req_xhigh.body
    assert f"{DEFAULT_MODEL} xhigh" in clean_xhigh, clean_xhigh[-500:]
    assert not fx.server.unexpected_requests, fx.server.unexpected_requests

    lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
    assert (
        dict(
            harness="codex",
            namespace="cli", binding="launch.interactive",
            implementation="cli",
            outcome="handoff_requested",
            controls=["launch.control.effort"],
        )
        in lines
    ), lines
    assert (
        dict(
            harness="codex",
            namespace="cli", binding="launch.interactive",
            implementation="cli",
            outcome="handoff_requested",
            controls=["launch.control.model", "launch.control.effort"],
        )
        in lines
    ), lines

# 2. Controlled mock codex: exact config override argv, composition, and conflict rejection.
with tempfile.TemporaryDirectory() as tmp:
    work = Path(tmp).resolve()
    calls = work / "calls.jsonl"
    fake = work / "codex"
    fake.write_text(
        f"""#!{sys.executable}
import json, sys
if sys.argv[1:] == ["--version"]:
    print("codex-cli {REVISION}")
    sys.exit(0)
with open({str(calls)!r}, "a") as fh:
    fh.write(json.dumps(sys.argv[1:]) + "\\n")
print(json.dumps(sys.argv[1:]))
sys.exit(42)
"""
    )
    fake.chmod(0o700)
    env = dict(PATH=str(work), HOME=str(work), CODEX_HOME=str(work))
    valid_id = "019e72f4-e09a-70f2-b2c2-a153a57b8cc0"

    # Reject invalid values, duplicates, and conflicting native overrides before invoking codex.
    for bad in (
        ["codex", "cli", "launch", "--effort"],
        ["codex", "cli", "launch", "--effort", "invalid"],
        ["codex", "cli", "launch", "--effort", "HIGH"],
        ["codex", "cli", "launch", "--effort", "low", "--effort", "high"],
        ["codex", "cli", "launch", "--effort", "high", "--", "--effort", "low"],
        ["codex", "cli", "launch", "--effort", "high", "--", "-c", "model_reasoning_effort=low"],
        ["codex", "cli", "launch", "--effort", "high", "--", "--config", "model_reasoning_effort=low"],
        ["codex", "cli", "launch", "--effort", "high", "--", "--config=model_reasoning_effort=low"],
        ["codex", "cli", "launch", "--effort", "high", "--", "-cmodel_reasoning_effort=low"],
        ["codex", "cli", "launch", "--effort", "high", "--", "-c=model_reasoning_effort=low"],
    ):
        res = run_cli(bad, env=env, cwd=work)
        assert res.returncode != 0, (bad, res.stdout, res.stderr)
    assert not calls.exists(), "invalid or conflicting --effort must fail before invoking codex"

    # Valid invocations preserve exact argv and native exit code 42.
    expected_invocations = [
        (
            ["codex", "cli", "launch", "--effort", "high", "--", "--no-daemon"],
            ["-c", "model_reasoning_effort=high", "--no-daemon"],
        ),
        (
            [
                "codex",
                "cli",
                "launch",
                "--model",
                "gpt-5.4",
                "--effort",
                "low",
                "--",
                "--no-daemon",
                "-c",
                "model_reasoning_summary=concise",
            ],
            [
                "--model",
                "gpt-5.4",
                "-c",
                "model_reasoning_effort=low",
                "--no-daemon",
                "-c",
                "model_reasoning_summary=concise",
            ],
        ),
        (
            ["codex", "cli", "launch", "--resume", valid_id, "--effort", "xhigh", "--", "--no-daemon"],
            ["resume", valid_id, "-c", "model_reasoning_effort=xhigh", "--no-daemon"],
        ),
        (
            ["codex", "cli", "launch", "--fork", valid_id, "--effort", "minimal", "--", "--no-daemon"],
            ["fork", valid_id, "-c", "model_reasoning_effort=minimal", "--no-daemon"],
        ),
        (
            ["codex", "cli", "launch", "--", "-c", "model_reasoning_effort=high"],
            ["-c", "model_reasoning_effort=high"],
        ),
    ]
    for cli_args, expected_argv in expected_invocations:
        res = run_cli(cli_args, env=env, cwd=work)
        assert res.returncode == 42, (cli_args, res.returncode, res.stderr)
        assert json.loads(res.stdout) == expected_argv, (cli_args, res.stdout, expected_argv)

    recorded = [json.loads(line) for line in calls.read_text().splitlines() if line.strip()]
    assert recorded == [argv for _, argv in expected_invocations], recorded

print("codex_effort ok")
