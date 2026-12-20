"""Scoped Codex adapter verification: discovery, version gating, help, trace, and PTY launch handoff."""

MEMBERS = ['capabilities', 'launch.control.model', 'launch.interactive']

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

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None

ANSI_RE = re.compile(rb"\x1b\[[0-9;?]*[a-zA-Z]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)")


def run_cli(args, *, env, cwd):
    return subprocess.run(
        [binary, *args],
        cwd=cwd,
        env=env,
        timeout=20,
        capture_output=True,
        text=True,
    )


def run_pty_launch(args, *, env, cwd, expect_bytes, type_after=None, timeout=10.0):
    """Run harnctl codex launch in a disposable PTY and return cleaned terminal output."""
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


# 1. Real Codex CLI discovery, help, trace, and disposable isolated PTY launch handoff.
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

    # Root help lists both harnesses.
    root_help = run_cli(["--help"], env=env, cwd=proj)
    assert root_help.returncode == 0, root_help.stderr
    assert "claude" in root_help.stdout and "codex" in root_help.stdout
    assert not root_help.stderr

    # Harness help lists capabilities and interface-prefixed commands, and emits no trace.
    codex_help = run_cli(["codex", "--trace", "--help"], env=env, cwd=proj)
    assert codex_help.returncode == 0, codex_help.stderr
    assert "harnctl codex" in codex_help.stdout
    assert "capabilities" in codex_help.stdout
    assert "cli launch" in codex_help.stdout
    assert "cli exec" in codex_help.stdout
    assert "process instance list" in codex_help.stdout
    assert "app-server session list" in codex_help.stdout
    assert "Use cli launch for an interactive session or cli exec for a non-interactive request. Use process instance list to find local processes." in codex_help.stdout
    assert not codex_help.stderr

    # Interface-scoped help filters commands by interface prefix and emits no trace.
    for iface, expected_cmd, excluded_cmd in (
        ("cli", "cli launch", "app-server session list"),
        ("process", "process instance list", "cli launch"),
        ("app-server", "app-server session list", "cli launch"),
    ):
        iface_help = run_cli(["codex", "--trace", iface, "--help"], env=env, cwd=proj)
        assert iface_help.returncode == 0, (iface, iface_help.stderr)
        usage_lines = [line for line in iface_help.stdout.splitlines() if line.startswith("  ")]
        assert any(expected_cmd in line for line in usage_lines), (iface, usage_lines)
        assert not any(excluded_cmd in line for line in usage_lines), (iface, usage_lines)
        assert not iface_help.stderr

    # Command help prints clap usage and emits no trace.
    cap_help = run_cli(["codex", "--trace", "capabilities", "--help"], env=env, cwd=proj)
    assert cap_help.returncode == 0, cap_help.stderr
    assert "Usage: capabilities" in cap_help.stdout
    assert not cap_help.stderr

    launch_help = run_cli(["codex", "--trace", "cli", "launch", "--help"], env=env, cwd=proj)
    assert launch_help.returncode == 0, launch_help.stderr
    assert "Usage: cli launch" in launch_help.stdout
    assert "--model <MODEL>" in launch_help.stdout
    assert "[CODEX_ARGS]..." in launch_help.stdout
    assert not launch_help.stderr

    # Unknown and legacy unprefixed commands fail cleanly (no legacy aliases).
    for legacy in (
        ["nonexistent"],
        ["launch"],
        ["exec", "hi"],
        ["instance", "list", "--project", str(proj)],
        ["session", "list", "--project", str(proj)],
        ["turn", "start", "--socket", str(root / "missing.sock"), "--thread", "t1", "hi"],
        ["hooks", "session-start", "--codex-home", str(codex_home), "--command", "echo ok"],
    ):
        unknown = run_cli(["codex", *legacy], env=env, cwd=proj)
        assert unknown.returncode != 0 and not unknown.stdout, (legacy, unknown.returncode, unknown.stdout, unknown.stderr)
        assert "unknown command" in unknown.stderr, (legacy, unknown.stderr)
    unknown_help = run_cli(["codex", "hooks", "session-start", "--help"], env=env, cwd=proj)
    assert unknown_help.returncode != 0 and "unknown interface or command" in unknown_help.stderr, unknown_help.stderr

    # Real codex capabilities with --trace to stderr.
    traced = run_cli(["codex", "--trace", "capabilities"], env=env, cwd=proj)
    assert traced.returncode == 0, traced.stderr
    payload = json.loads(traced.stdout)
    assert payload["meta"] == dict(
        harness="codex", capability="capabilities", implementation="cli", outcome="observed"
    )
    assert json.loads(traced.stderr.strip()) == payload["meta"]

    res = payload["result"]
    assert res["harness"] == "codex"
    assert res["installed_version"] == "0.179.0"
    assert res["reference_version"] == "0.179.0"
    assert res["version_match"] is True
    assert res["counts"]["commands"] == 41
    assert res["counts"]["implemented"] == 48
    assert res["counts"]["verified"] == 48
    assert res["commands"] == {
        "app-server mcp status": "protocol.mcp_server.status.list",
        "app-server session compact": "session.thread.compact.start",
        "app-server session background-terminals list": "session.thread.background_terminals.list",
        "app-server session model": "session.thread.model.set",
        "process instance list": "instance.process.list",
        "capabilities": "capabilities",
        "cli launch": "launch.interactive",
        "cli exec": "launch.exec",
        "app-server session list": "session.thread.list",
        "app-server session read": "session.thread.read",
        "app-server session turns": "session.thread.turns.list",
        "app-server session items": "session.thread.items.list",
        "app-server session items read": "session.thread.items.read",
        "app-server session loaded": "session.thread.loaded.list",
        "app-server session token-usage": "session.event.thread.token_usage.updated",
        "app-server turn start": "protocol.turn.start",
        "app-server turn events": "protocol.turn.events",
        "app-server turn events stream": "protocol.turn.events.stream",
        "app-server user-input pending": "protocol.tool.request_user_input.pending",
        "app-server user-input reply": "protocol.tool.request_user_input",
        "app-server approval pending": "protocol.approval.pending",
        "app-server approval command": "protocol.approval.command",
        "app-server approval file-change": "protocol.approval.file_change",
        "app-server approval permissions": "protocol.approval.permissions",
        "app-server turn steer": "protocol.turn.steer",
        "app-server turn interrupt": "protocol.turn.interrupt",
        "app-server turn status": "protocol.turn.status",
        "app-server subagents list": "subagents.protocol.list",
        "app-server subagents activity": "subagents.protocol.observe-activity",
        "app-server model list": "protocol.model.list",
        "app-server collaboration-mode list": "protocol.collaboration_mode.list",
        "app-server account read": "protocol.account.read",
        "app-server account rate-limits": "protocol.account.rate_limits.read",
        "app-server skills list": "protocol.skills.list",
        "app-server hooks session-start": "hooks.session_start.inject_context",
        "app-server hooks session-end": "hooks.session_end.observe",
        "app-server hooks user-prompt-submit": "hooks.user_prompt_submit.inject_context",
        "app-server hooks pre-tool-use": "hooks.pre_tool_use.veto",
        "app-server hooks pre-compact": "hooks.pre_compact.veto",
        "app-server hooks subagent-start": "hooks.subagent_start.observe",
        "app-server hooks subagent-stop": "hooks.subagent_stop.observe",
    }
    assert res["reference"]["capabilities"]["implemented"] is True
    assert res["reference"]["capabilities"]["verified"] is True
    assert res["reference"]["capabilities"]["available"] is True
    assert res["reference"]["launch.interactive"]["implemented"] is True
    assert res["reference"]["launch.interactive"]["verified"] is True
    assert res["reference"]["launch.interactive"]["available"] is True
    assert res["reference"]["launch.interactive"]["command"] == "cli launch"
    assert res["reference"]["launch.interactive"]["contract"]["output"]["mode"] == "handoff"
    assert res["reference"]["launch.control.model"]["implemented"] is True
    assert res["reference"]["launch.control.model"]["verified"] is True
    assert res["reference"]["launch.control.model"]["available"] is True
    assert res["reference"]["launch.control.model"]["command"] == "cli launch"
    assert res["reference"]["launch.control.model"]["parameter"] == "model"
    assert res["reference"]["launch.control.resume"]["implemented"] is True
    assert res["reference"]["launch.control.resume"]["verified"] is True
    assert res["reference"]["launch.control.resume"]["available"] is True
    assert res["reference"]["launch.control.fork"]["implemented"] is True
    assert res["reference"]["launch.control.fork"]["verified"] is True
    assert res["reference"]["launch.control.fork"]["available"] is True
    assert res["reference"]["launch.exec"]["implemented"] is True
    assert res["reference"]["launch.exec"]["verified"] is True
    assert res["reference"]["launch.exec"]["available"] is True
    for op_name in (
        "session.thread.list",
        "session.thread.read",
        "session.thread.turns.list",
        "session.thread.items.list",
        "session.thread.items.read",
        "subagents.protocol.list",
        "protocol.model.list",
        "protocol.skills.list",
    ):
        assert res["reference"][op_name]["implemented"] is True, op_name
        assert res["reference"][op_name]["verified"] is True, op_name
        assert res["reference"][op_name]["available"] is True, op_name
    for op_name in (
        "session.thread.loaded.list",
        "protocol.turn.start",
        "protocol.turn.events",
        "protocol.tool.request_user_input.pending",
        "protocol.tool.request_user_input",
        "protocol.approval.pending",
        "protocol.approval.command",
        "protocol.approval.file_change",
        "protocol.turn.steer",
        "protocol.turn.interrupt",
        "protocol.turn.status",
    ):
        assert res["reference"][op_name]["implemented"] is True, op_name
        assert res["reference"][op_name]["verified"] is True, op_name
        assert res["reference"][op_name]["available"] is None, op_name
    assert res["reference"]["session.thread.resume"]["implemented"] is False
    assert res["reference"]["session.thread.fork"]["implemented"] is False
    assert set(res["groups"].keys()) == {
        "adapter",
        "launch",
        "protocol",
        "hooks",
        "session",
        "instance",
        "interactive",
        "subagents",
    }

    # --trace=PATH appends JSON receipts to a file.
    trace_file = trace_arg if trace_arg is not None else root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)
    to_file = run_cli(["codex", f"--trace={trace_file}", "capabilities"], env=env, cwd=proj)
    assert to_file.returncode == 0, to_file.stderr
    assert not to_file.stderr

    # Real Codex interactive launch handoff in a disposable PTY (default model + input echo, no Enter).
    clean, alive = run_pty_launch(
        ["codex", f"--trace={trace_file}", "cli", "launch", "--", "--no-daemon", "--no-alt-screen"],
        env=env,
        cwd=proj,
        expect_bytes=(b"OpenAI Codex (v0.179.0)", b"default-local-model"),
        type_after=b"lavender",
    )
    assert alive, clean[-300:]
    assert "OpenAI Codex (v0.179.0)" in clean, clean[-300:]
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
            "--",
            "--no-daemon",
            "--no-alt-screen",
        ],
        env=env,
        cwd=proj,
        expect_bytes=(b"OpenAI Codex (v0.179.0)", b"gpt-local-probe"),
    )
    assert alive_model, clean_model[-300:]
    assert "OpenAI Codex (v0.179.0)" in clean_model, clean_model[-300:]
    assert "gpt-local-probe" in clean_model, clean_model[-300:]

    lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
    assert payload["meta"] in lines
    assert (
        dict(
            harness="codex", capability="launch.interactive",
            implementation="cli",
            outcome="handoff_requested",
            controls=[],
        )
        in lines
    )
    assert (
        dict(
            harness="codex", capability="launch.interactive",
            implementation="cli",
            outcome="handoff_requested",
            controls=["launch.control.model"],
        )
        in lines
    )

# 2. Version gating, passthrough preservation, and pre-launch guards with a controlled mock codex.
with tempfile.TemporaryDirectory() as tmp:
    work = Path(tmp).resolve()
    calls = work / "calls.jsonl"
    fake = work / "codex"
    fake.write_text(
        f"""#!{sys.executable}
import json, sys
if sys.argv[1:] == ["--version"]:
    print("codex-cli 0.178.0")
    sys.exit(0)
with open({str(calls)!r}, "a") as fh:
    fh.write(json.dumps(sys.argv[1:]) + "\\n")
print(json.dumps(sys.argv[1:]))
sys.exit(42)
"""
    )
    fake.chmod(0o700)
    env = dict(PATH=str(work), HOME=str(work), CODEX_HOME=str(work))

    gated = run_cli(["codex", "--trace", "capabilities"], env=env, cwd=work)
    assert gated.returncode == 0, gated.stderr
    gated_payload = json.loads(gated.stdout)
    assert json.loads(gated.stderr.strip()) == gated_payload["meta"]
    gated_res = gated_payload["result"]
    assert gated_res["installed_version"] == "0.178.0"
    assert gated_res["version_match"] is False
    assert gated_res["counts"]["verified"] == 0
    assert gated_res["reference"]["capabilities"]["verified"] is False
    assert gated_res["reference"]["launch.interactive"]["verified"] is False
    assert gated_res["reference"]["launch.interactive"]["available"] is True
    assert gated_res["reference"]["launch.control.model"]["verified"] is False
    assert gated_res["reference"]["launch.control.model"]["available"] is True

    # Guarded failures must reject before launching codex.
    for bad in (
        ["cli", "launch", "--model"],
        ["cli", "launch", "--model", ""],
        ["cli", "launch", "--model", "gpt 5"],
        ["cli", "launch", "--model", "gpt\n5"],
        ["cli", "launch", "--model=-foo"],
        ["cli", "launch", "--model", "a", "--model", "b"],
        ["cli", "launch", "--no-daemon"],
        ["cli", "launch", "--model", "a", "--", "--model", "b"],
        ["cli", "launch", "--model", "a", "--", "--model=b"],
        ["cli", "launch", "--model", "a", "--", "-m", "b"],
        ["cli", "launch", "--model", "a", "--", "-m=b"],
        ["cli", "launch", "--model", "a", "--", "-mb"],
        ["cli", "launch", "--model", "a", "--", "-c", "model=b"],
        ["cli", "launch", "--model", "a", "--", "--config", "model=b"],
        ["cli", "launch", "--model", "a", "--", "--config=model=b"],
        ["cli", "launch", "--model", "a", "--", "-cmodel=b"],
        ["cli", "launch", "--model", "a", "--", "-c", "model = b"],
        ["cli", "launch", "--", "resume"],
        ["cli", "launch", "--", "resume", "--last"],
        ["cli", "launch", "--", "--no-daemon", "resume"],
        ["cli", "launch", "--", "fork"],
        ["cli", "launch", "--", "-C", str(work), "fork", "--last"],
        ["cli", "launch", "--", "exec", "hi"],
        ["cli", "launch", "--", "e", "hi"],
        ["cli", "launch", "--", "login"],
        ["cli", "launch", "--", "--codex-run-as-apply-patch"],
    ):
        res = run_cli(["codex", *bad], env=env, cwd=work)
        assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stderr)
    assert not calls.exists(), "invalid launch arguments must fail before exec"

    # Valid handoff preserves argv without shell expansion, exit status, stdout, and trace receipt.
    handoff = run_cli(
        [
            "codex",
            "--trace",
            "cli",
            "launch",
            "--model",
            "gpt-5",
            "--",
            "--no-daemon",
            "-c",
            "model_reasoning_effort=high",
            "--",
            "resume $not_expanded",
        ],
        env=env,
        cwd=work,
    )
    assert handoff.returncode == 42, (handoff.returncode, handoff.stderr)
    assert json.loads(handoff.stdout) == [
        "--model",
        "gpt-5",
        "--no-daemon",
        "-c",
        "model_reasoning_effort=high",
        "--",
        "resume $not_expanded",
    ]
    assert json.loads(handoff.stderr.strip()) == dict(
        harness="codex", capability="launch.interactive",
        implementation="cli",
        outcome="handoff_requested",
        controls=["launch.control.model"],
    )

    # Unrecognized version fails and records unknown trace outcome.
    fake.write_text("#!/bin/sh\necho 'garbage output string'\n")
    bad = run_cli(["codex", "--trace", "capabilities"], env=env, cwd=work)
    assert bad.returncode != 0 and not bad.stdout
    trace_lines = [l for l in bad.stderr.splitlines() if l.startswith("{")]
    assert len(trace_lines) == 1
    assert json.loads(trace_lines[0]) == dict(
        harness="codex", capability="capabilities", implementation="cli", outcome="unknown"
    )

print("Codex discovery, version gating, guarded --model, passthrough, and PTY launch handoff passed.")
