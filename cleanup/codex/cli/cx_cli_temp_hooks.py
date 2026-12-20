"""Cleanup check for cli exec and cli launch temporary hooks: zero residue and clean recovery after SIGTERM/SIGKILL."""

MEMBERS = [
    "launch.exec",
    "launch.exec.on",
    "launch.exec.trust_hooks",
    "launch.interactive",
    "launch.control.on",
    "launch.control.trust_hooks",
]

import json
import os
from pathlib import Path
import signal
import subprocess
import sys

sys.dont_write_bytecode = True
REPO_ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO_ROOT / "conformance" / "codex"))
import temp_hooks_fixture as th_mod

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None

responder = th_mod.GatedTextResponder("cleanup-hold-prompt", default_text="cleanup-temp-hooks-ok")
with th_mod.TempHooksFixture(responder=responder) as fx:
    trace_file = trace_arg if trace_arg is not None else fx.root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    _, ss_cmd, ss_log, ss_marker = fx.make_hook("cln_ss", "SessionStart", "CLEANUP_CLI_SS", expected_cwd=fx.proj_a)
    _, ups_cmd, ups_log, ups_marker = fx.make_hook("cln_ups", "UserPromptSubmit", "CLEANUP_CLI_UPS", expected_cwd=fx.proj_a)

    # 1. Normal completion of hooked cli exec leaves zero config/project/rollout residue.
    res_exec = fx.run_cli(
        binary,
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
            "--on",
            "SessionStart",
            ss_cmd,
            "--on",
            "UserPromptSubmit",
            ups_cmd,
            "--trust-hooks",
            "cleanup-exec-normal",
        ],
    )
    assert res_exec.returncode == 0, res_exec.stderr
    assert th_mod.rollout_files(fx.codex_home) == {}
    fx.assert_invariants()

    # 2. Abrupt SIGKILL of hooked cli exec leaves zero residue and does not affect fresh exec.
    responder.entered.clear()
    responder.release.clear()
    proc = subprocess.Popen(
        [
            str(binary),
            "codex",
            f"--trace={trace_file}",
            "cli",
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "--sandbox",
            "read-only",
            "--on",
            "SessionStart",
            ss_cmd,
            "--on",
            "UserPromptSubmit",
            ups_cmd,
            "--trust-hooks",
            "cleanup-hold-prompt",
        ],
        cwd=fx.proj_a,
        env=fx.env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        start_new_session=True,
    )
    try:
        assert responder.entered.wait(timeout=15.0), "hooked exec never reached Responses endpoint before SIGKILL"
        os.killpg(proc.pid, signal.SIGKILL)
        proc.wait(timeout=5)
    finally:
        responder.release.set()

    assert th_mod.rollout_files(fx.codex_home) == {}
    fx.assert_invariants()

    fx.server.clear_requests()
    res_fresh_exec = fx.run_cli(
        binary,
        [
            "codex",
            "cli",
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "--sandbox",
            "read-only",
            "cleanup-exec-fresh-after-kill",
        ],
    )
    assert res_fresh_exec.returncode == 0, res_fresh_exec.stderr
    assert len(fx.server.requests) == 1
    th_mod.assert_markers_in_request(fx.server.requests[0], absent=(ss_marker, ups_marker))

    # 3. Clean SIGTERM and abrupt SIGKILL of hooked cli launch leave zero residue; fresh launch stays clean.
    for sig in (signal.SIGTERM, signal.SIGKILL):
        responder.entered.clear()
        responder.release.set()
        fx.server.clear_requests()
        clean, alive, _ = fx.run_pty_launch(
            binary,
            [
                "codex",
                f"--trace={trace_file}",
                "cli",
                "launch",
                "--on",
                "SessionStart",
                ss_cmd,
                "--on",
                "UserPromptSubmit",
                ups_cmd,
                "--trust-hooks",
                "--",
                "--no-daemon",
                "--no-alt-screen",
                "cleanup-launch-prompt",
            ],
            expect_bytes=(b"cleanup-temp-hooks-ok",),
            wait_for_requests=1,
            kill_sig=sig,
        )
        assert alive, (sig, clean[-400:])
        fx.assert_invariants(allow_tui=True)

    fx.server.clear_requests()
    clean_fresh, alive_fresh, _ = fx.run_pty_launch(
        binary,
        [
            "codex",
            "cli",
            "launch",
            "--",
            "--no-daemon",
            "--no-alt-screen",
            "cleanup-launch-fresh",
        ],
        expect_bytes=(b"cleanup-temp-hooks-ok",),
        wait_for_requests=1,
    )
    assert alive_fresh, clean_fresh[-400:]
    fresh_reqs = [r for r in fx.server.requests if "cleanup-launch-fresh" in r.input_texts(role="user")]
    assert len(fresh_reqs) >= 1, fx.server.requests
    for req in fx.server.requests:
        th_mod.assert_markers_in_request(req, absent=(ss_marker, ups_marker))
    fx.assert_invariants(allow_tui=True)

    # Hook scripts ran only during the 4 hooked runs (2 exec + 2 launch), never during fresh runs.
    assert len(th_mod.read_jsonl(ss_log)) == 4, th_mod.read_jsonl(ss_log)
    assert len(th_mod.read_jsonl(ups_log)) == 4, th_mod.read_jsonl(ups_log)

    th_mod.assert_trace_has(
        trace_file,
        dict(
            harness="codex",
            namespace="cli",
            binding="launch.exec",
            implementation="cli",
            outcome="dispatched",
            controls=["launch.exec.on", "launch.exec.trust_hooks"],
        ),
    )
    th_mod.assert_trace_has(
        trace_file,
        dict(
            harness="codex",
            namespace="cli",
            binding="launch.interactive",
            implementation="cli",
            outcome="handoff_requested",
            controls=["launch.control.on", "launch.control.trust_hooks"],
        ),
    )
