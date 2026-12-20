"""Scoped Codex interactive launch --sandbox and --approval-policy verification."""

MEMBERS = ['launch.control.approval_policy', 'launch.control.sandbox']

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


def run_pty_status(args, *, env, cwd, expect_patterns, timeout=14.0):
    """Run harnctl codex cli launch in a disposable PTY, open /status Configuration tab, and return (clean, alive)."""
    compiled = [re.compile(pat) for pat in expect_patterns]
    master, slave = pty.openpty()
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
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
        stage = 0
        stage_at = None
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
                if stage == 0 and f"OpenAI Codex (v{REVISION})".encode() in clean and b"Ask Codex" in clean:
                    stage = 1
                    stage_at = time.monotonic()
                if stage in (1, 2, 3) and b"Session status" in clean:
                    os.write(master, b"\x1b[C")
                    stage = 4
                    stage_at = time.monotonic()
                if stage >= 4 and all(p.search(clean) for p in compiled):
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


# 1. Real Codex isolated PTY handoff and /status readback (no live model requests).
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp).resolve()
    home = root / "home"
    codex_home = root / "codex_home"
    proj = root / "proj"
    tmpdir = root / "tmp"
    for p in (home, codex_home, proj, tmpdir):
        p.mkdir()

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
""",
        encoding="utf-8",
    )

    pty_env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        TMPDIR=str(tmpdir),
        CODEX_HOME=str(codex_home),
        TERM="xterm-256color",
    )

    # Launch help advertises typed --sandbox and --approval-policy and no bypass options.
    launch_help = run_cli(["codex", "cli", "launch", "--help"], env=pty_env, cwd=proj)
    assert launch_help.returncode == 0, launch_help.stderr
    assert "--sandbox <MODE>" in launch_help.stdout, launch_help.stdout
    assert "--approval-policy <POLICY>" in launch_help.stdout, launch_help.stdout
    help_option_lines = [
        line.strip() for line in launch_help.stdout.splitlines() if line.strip().startswith("--")
    ]
    for forbidden in (
        "--dangerously-bypass-approvals-and-sandbox",
        "--yolo",
        "--approve-for-me",
        "--not-so-yolo",
        "--dangerously-bypass-hook-trust",
    ):
        assert not any(line.startswith(forbidden) for line in help_option_lines), (
            forbidden,
            help_option_lines,
        )

    # Capabilities report exposes both controls as verified typed launch parameters.
    caps_proc = run_cli(["codex", "bindings"], env=pty_env, cwd=proj)
    assert caps_proc.returncode == 0, caps_proc.stderr
    caps = json.loads(caps_proc.stdout)["result"]
    assert caps["version_match"] is True
    for op_name, param in (
        ("launch.control.sandbox", "sandbox"),
        ("launch.control.approval_policy", "approval-policy"),
    ):
        entry = caps["interfaces"]["cli"][op_name]
        assert entry["implemented"] is True, (op_name, entry)
        assert entry["available"] is True, (op_name, entry)
        assert entry["command"] == "cli launch", (op_name, entry)
        assert entry["parameter"] == param, (op_name, entry)

    launch_inputs = {
        inp["name"]: inp for inp in caps["interfaces"]["cli"]["launch.interactive"]["contract"]["inputs"]
    }
    assert launch_inputs["sandbox"]["choices"] == [
        "read-only",
        "workspace-write",
        "danger-full-access",
    ], launch_inputs["sandbox"]
    assert launch_inputs["approval-policy"]["choices"] == [
        "on-request",
        "never",
    ], launch_inputs["approval-policy"]

    trace_file = trace_arg if trace_arg is not None else root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    # 1a. --sandbox read-only -> /status reports Read Only (Ask for approval).
    ro_pat = r"Permissions:\s*Read\s*Only\s*\(Ask\s*for\s*approval\)"
    clean_ro, alive_ro = run_pty_status(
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
        env=pty_env,
        cwd=proj,
        expect_patterns=(ro_pat.encode(),),
    )
    assert alive_ro, clean_ro[-800:]
    assert re.search(ro_pat, clean_ro), clean_ro[-800:]

    # 1b. --approval-policy never -> /status reports never instead of Ask for approval.
    never_pat = r"Permissions:[^\n]*\(never\)"
    clean_never, alive_never = run_pty_status(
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
        env=pty_env,
        cwd=proj,
        expect_patterns=(never_pat.encode(),),
    )
    assert alive_never, clean_never[-800:]
    assert re.search(never_pat, clean_never), clean_never[-800:]

    # 1c. Combined --sandbox danger-full-access --approval-policy on-request -> Custom (danger-full-access, Ask for approval).
    combo_pat = r"Permissions:\s*Custom\s*\(danger-full-access,\s*Ask\s*for\s*approval\)"
    clean_combo, alive_combo = run_pty_status(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "launch",
            "--sandbox",
            "danger-full-access",
            "--approval-policy",
            "on-request",
            "--",
            "--no-daemon",
            "--no-alt-screen",
        ],
        env=pty_env,
        cwd=proj,
        expect_patterns=(combo_pat.encode(),),
    )
    assert alive_combo, clean_combo[-800:]
    assert re.search(combo_pat, clean_combo), clean_combo[-800:]

    lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
    for expected_controls in (
        ["launch.control.sandbox"],
        ["launch.control.approval_policy"],
        ["launch.control.sandbox", "launch.control.approval_policy"],
    ):
        assert (
            dict(
                harness="codex",
                namespace="cli", binding="launch.interactive",
                implementation="cli",
                outcome="handoff_requested",
                controls=expected_controls,
            )
            in lines
        ), (expected_controls, lines)

# 2. Controlled mock codex: validation, bypass rejection, conflict guards, and argv preservation.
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
""",
        encoding="utf-8",
    )
    fake.chmod(0o700)
    env = dict(PATH=str(work), HOME=str(work), CODEX_HOME=str(work))

    valid_id = "019e72f4-e09a-70f2-b2c2-a153a57b8cc0"

    for bad in (
        ["cli", "launch", "--sandbox"],
        ["cli", "launch", "--sandbox", ""],
        ["cli", "launch", "--sandbox", "full-access"],
        ["cli", "launch", "--sandbox", "read-only", "--sandbox", "workspace-write"],
        ["cli", "launch", "--approval-policy"],
        ["cli", "launch", "--approval-policy", ""],
        ["cli", "launch", "--approval-policy", "untrusted"],
        ["cli", "launch", "--approval-policy", "on-failure"],
        ["cli", "launch", "--approval-policy", "on-request", "--approval-policy", "never"],
        ["cli", "launch", "--dangerously-bypass-approvals-and-sandbox"],
        ["cli", "launch", "--yolo"],
        ["cli", "launch", "--approve-for-me"],
        ["cli", "launch", "--not-so-yolo"],
        ["cli", "launch", "--dangerously-bypass-hook-trust"],
        ["cli", "launch", "--sandbox", "read-only", "--", "--sandbox", "workspace-write"],
        ["cli", "launch", "--sandbox", "read-only", "--", "--sandbox=workspace-write"],
        ["cli", "launch", "--sandbox", "read-only", "--", "-s", "workspace-write"],
        ["cli", "launch", "--sandbox", "read-only", "--", "-s=workspace-write"],
        ["cli", "launch", "--sandbox", "read-only", "--", "-sworkspace-write"],
        ["cli", "launch", "--sandbox", "read-only", "--", "-c", "sandbox_mode=workspace-write"],
        ["cli", "launch", "--sandbox", "read-only", "--", "--config=sandbox_mode=workspace-write"],
        ["cli", "launch", "--sandbox", "read-only", "--", "-csandbox_mode=workspace-write"],
        ["cli", "launch", "--sandbox", "read-only", "--", "--approve-for-me"],
        ["cli", "launch", "--sandbox", "read-only", "--", "--not-so-yolo"],
        ["cli", "launch", "--sandbox", "read-only", "--", "--dangerously-bypass-approvals-and-sandbox"],
        ["cli", "launch", "--sandbox", "read-only", "--", "--yolo"],
        ["cli", "launch", "--sandbox", "read-only", "--", "--cloud"],
        ["cli", "launch", "--sandbox", "read-only", "--", "--env", "env_1"],
        ["cli", "launch", "--approval-policy", "on-request", "--", "--ask-for-approval", "never"],
        ["cli", "launch", "--approval-policy", "on-request", "--", "--ask-for-approval=never"],
        ["cli", "launch", "--approval-policy", "on-request", "--", "-a", "never"],
        ["cli", "launch", "--approval-policy", "on-request", "--", "-a=never"],
        ["cli", "launch", "--approval-policy", "on-request", "--", "-anever"],
        ["cli", "launch", "--approval-policy", "on-request", "--", "-c", "approval_policy=never"],
        ["cli", "launch", "--approval-policy", "on-request", "--", "--config=approval_policy=never"],
        ["cli", "launch", "--approval-policy", "on-request", "--", "-capproval_policy=never"],
        ["cli", "launch", "--approval-policy", "on-request", "--", "--approve-for-me"],
        ["cli", "launch", "--approval-policy", "on-request", "--", "--not-so-yolo"],
        [
            "cli","launch",
            "--approval-policy",
            "on-request",
            "--",
            "--dangerously-bypass-approvals-and-sandbox",
        ],
        ["cli", "launch", "--approval-policy", "on-request", "--", "--yolo"],
        ["cli", "launch", "--approval-policy", "on-request", "--", "--cloud"],
        ["cli", "launch", "--approval-policy", "on-request", "--", "--env=env_1"],
    ):
        res = run_cli(["codex", *bad], env=env, cwd=work)
        assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stderr)
    assert not calls.exists(), "invalid or conflicting sandbox/approval args must fail before exec"

    # Valid composition with --resume, --model, non-conflicting -c note, and nested -- prompt.
    handoff = run_cli(
        [
            "codex",
            "--trace",
            "cli",
            "launch",
            "--resume",
            valid_id,
            "--model",
            "gpt-5",
            "--sandbox",
            "workspace-write",
            "--approval-policy",
            "never",
            "--",
            "--no-daemon",
            "-c",
            "note=--sandbox",
            "--",
            "--sandbox",
        ],
        env=env,
        cwd=work,
    )
    assert handoff.returncode == 42, (handoff.returncode, handoff.stderr)
    assert json.loads(handoff.stdout) == [
        "resume",
        valid_id,
        "--model",
        "gpt-5",
        "--sandbox",
        "workspace-write",
        "--ask-for-approval",
        "never",
        "--no-daemon",
        "-c",
        "note=--sandbox",
        "--",
        "--sandbox",
    ]
    assert json.loads(handoff.stderr.strip()) == dict(
        harness="codex",
        namespace="cli", binding="launch.interactive",
        implementation="cli",
        outcome="handoff_requested",
        controls=[
            "launch.control.model",
            "launch.control.resume",
            "launch.control.sandbox",
            "launch.control.approval_policy",
        ],
    )

print("Codex interactive launch --sandbox and --approval-policy checks passed.")
