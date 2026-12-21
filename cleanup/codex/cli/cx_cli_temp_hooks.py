"""Cleanup check for cli exec and cli launch temporary hooks: zero residue, intended persistence, non-persistence across resume, and recovery after SIGTERM/SIGKILL."""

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
import secrets
import shlex
import signal
import subprocess
import sys

sys.dont_write_bytecode = True
REPO_ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO_ROOT / "conformance" / "codex"))
import temp_hooks_fixture as th_mod


def make_nonce_hook(directory: Path, name: str, event_name: str, prefix: str, *, expected_cwd: Path):
    """Create a hook that logs each call and emits an invocation-numbered marker."""
    token = f"{prefix}_{secrets.token_hex(4)}"
    script = directory / f"{name}.py"
    log_path = directory / f"{name}.jsonl"
    script.write_text(
        f"""#!/usr/bin/env python3
import json
from pathlib import Path
import sys

event = json.load(sys.stdin)
assert event["hook_event_name"] == {json.dumps(event_name)}, event
assert Path(event["cwd"]).resolve() == Path({json.dumps(str(expected_cwd))}).resolve(), event
log = Path({json.dumps(str(log_path))})
prev = [line for line in log.read_text(encoding="utf-8").splitlines() if line.strip()] if log.exists() else []
n = len(prev) + 1
with log.open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(event) + "\\n")
print(json.dumps({{
    "hookSpecificOutput": {{
        "hookEventName": {json.dumps(event_name)},
        "additionalContext": f"{token}_CALL_{{n}}",
    }}
}}))
""",
        encoding="utf-8",
    )
    script.chmod(0o700)
    return script, shlex.join([sys.executable, str(script)]), log_path, token


binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None

responder = th_mod.GatedTextResponder("cleanup-hold-prompt", default_text="cleanup-temp-hooks-ok")
with th_mod.TempHooksFixture(responder=responder) as fx:
    trace_file = trace_arg if trace_arg is not None else fx.root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    # Seed baseline untrusted + trusted persistent hooks to verify intended persistence
    # survives temporary hook runs, SIGKILL/SIGTERM aborts, and subsequent plain invocations.
    _, base_u_cmd, base_u_log, base_u_marker = fx.make_hook("cln_cli_base_u", "UserPromptSubmit", "CLN_CLI_BASE_UNTRUSTED")
    _, base_t_cmd, base_t_log, base_t_marker = fx.make_hook("cln_cli_base_t", "UserPromptSubmit", "CLN_CLI_BASE_TRUSTED")
    with fx.config_path.open("a", encoding="utf-8") as cfg:
        cfg.write(
            "\n[[hooks.UserPromptSubmit]]\n\n[[hooks.UserPromptSubmit.hooks]]\n"
            f'type = "command"\ncommand = {json.dumps(base_u_cmd)}\ntimeout = 5\n'
        )
    seed_res = fx.run_cli(
        binary,
        [
            "codex", "app-server", "hooks", "user-prompt-submit",
            "--codex-home", str(fx.codex_home),
            "--project", str(fx.proj_a),
            "--command", base_t_cmd,
            "--trust",
        ],
    )
    assert seed_res.returncode == 0, seed_res.stderr
    fx.baseline_config_bytes = fx.config_path.read_bytes()

    _, ss_cmd, ss_log, ss_marker = fx.make_hook("cln_ss", "SessionStart", "CLEANUP_CLI_SS", expected_cwd=fx.proj_a)
    _, ups_cmd, ups_log, ups_marker = fx.make_hook("cln_ups", "UserPromptSubmit", "CLEANUP_CLI_UPS", expected_cwd=fx.proj_a)

    # 1. Normal completion of hooked cli exec leaves zero config/project/rollout residue.
    fx.server.clear_requests()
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
    assert len(fx.server.requests) == 1
    th_mod.assert_markers_in_request(
        fx.server.requests[0],
        present=(ss_marker, ups_marker, base_t_marker),
        absent=(base_u_marker,),
    )
    assert th_mod.rollout_files(fx.codex_home) == {}
    fx.assert_invariants()

    # 2. Abrupt SIGKILL of hooked cli exec leaves zero residue and preserves baseline trusted hook.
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
    th_mod.assert_markers_in_request(
        fx.server.requests[0],
        present=(base_t_marker,),
        absent=(ss_marker, ups_marker, base_u_marker),
    )

    # 3. Clean SIGTERM and abrupt SIGKILL of hooked cli launch leave zero residue; fresh launch stays clean
    #    and preserves baseline trusted hook.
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
            expect_bytes=(b"Hooks need review", b"cleanup-temp-hooks-ok"),
            send_when_seen=(b"enter confirm", (b"3", b"\r")),
            wait_for_requests=1,
            kill_sig=sig,
        )
        assert alive and len(fx.server.requests) >= 1, (sig, clean[-400:])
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
        expect_bytes=(b"Hooks need review", b"cleanup-temp-hooks-ok"),
        send_when_seen=(b"enter confirm", (b"3", b"\r")),
        wait_for_requests=1,
    )
    assert alive_fresh, clean_fresh[-400:]
    fresh_reqs = [r for r in fx.server.requests if "cleanup-launch-fresh" in r.input_texts(role="user")]
    assert len(fresh_reqs) >= 1, fx.server.requests
    th_mod.assert_markers_in_request(fresh_reqs[0], present=(base_t_marker,))
    for req in fx.server.requests:
        th_mod.assert_markers_in_request(req, absent=(ss_marker, ups_marker, base_u_marker))
    fx.assert_invariants(allow_tui=True)

    # 4. Persistent (non-ephemeral) cli exec with --on must NOT persist temporary hooks into rollout
    #    or re-run them when resumed via cli exec --resume or cli launch --resume without --on.
    p_ss_script, p_ss_cmd, p_ss_log, p_ss_tok = make_nonce_hook(
        fx.hook_dir, "cln_persist_ss", "SessionStart", "PERSIST_SS", expected_cwd=fx.proj_a
    )
    p_ups_script, p_ups_cmd, p_ups_log, p_ups_tok = make_nonce_hook(
        fx.hook_dir, "cln_persist_ups", "UserPromptSubmit", "PERSIST_UPS", expected_cwd=fx.proj_a
    )
    fx.server.clear_requests()
    res_persist = fx.run_cli(
        binary,
        [
            "codex",
            "cli",
            "exec",
            "--skip-git-repo-check",
            "--strict-config",
            "--sandbox",
            "read-only",
            "--on",
            "SessionStart",
            p_ss_cmd,
            "--on",
            "UserPromptSubmit",
            p_ups_cmd,
            "--trust-hooks",
            "cleanup-persist-turn-1",
        ],
    )
    assert res_persist.returncode == 0, res_persist.stderr
    persist_tid = json.loads(res_persist.stdout)["result"]["thread_id"]
    assert len(th_mod.read_jsonl(p_ss_log)) == 1
    assert len(th_mod.read_jsonl(p_ups_log)) == 1
    assert len(fx.server.requests) == 1
    th_mod.assert_markers_in_request(
        fx.server.requests[0],
        present=(f"{p_ss_tok}_CALL_1", f"{p_ups_tok}_CALL_1", base_t_marker),
        absent=(base_u_marker,),
    )

    rollouts = th_mod.rollout_files(fx.codex_home)
    assert rollouts, "expected persistent rollout file"
    for rel, raw in rollouts.items():
        text = raw.decode("utf-8", errors="replace")
        assert str(p_ss_script) not in text and str(p_ups_script) not in text, (rel, text)
        assert "sessionFlags" not in text, (rel, text)

    # Resuming without --on via cli exec --resume must NOT re-run temporary hooks, while baseline trusted hook runs.
    fx.server.clear_requests()
    res_resume_exec = fx.run_cli(
        binary,
        [
            "codex",
            "cli",
            "exec",
            "--resume",
            persist_tid,
            "--skip-git-repo-check",
            "--strict-config",
            "--sandbox",
            "read-only",
            "cleanup-persist-resume-exec",
        ],
    )
    assert res_resume_exec.returncode == 0, res_resume_exec.stderr
    assert len(th_mod.read_jsonl(p_ss_log)) == 1
    assert len(th_mod.read_jsonl(p_ups_log)) == 1
    assert len(fx.server.requests) == 1
    th_mod.assert_markers_in_request(
        fx.server.requests[0],
        present=(base_t_marker,),
        absent=(f"{p_ss_tok}_CALL_2", f"{p_ups_tok}_CALL_2", base_u_marker),
    )

    # Resuming without --on via cli launch --resume must NOT re-run temporary hooks either.
    fx.server.clear_requests()
    clean_res_launch, alive_res_launch, _ = fx.run_pty_launch(
        binary,
        [
            "codex",
            "cli",
            "launch",
            "--resume",
            persist_tid,
            "--",
            "--no-daemon",
            "--no-alt-screen",
            "cleanup-persist-resume-launch",
        ],
        expect_bytes=(b"Hooks need review", b"cleanup-temp-hooks-ok"),
        send_when_seen=(b"enter confirm", (b"3", b"\r")),
        wait_for_requests=1,
    )
    assert alive_res_launch, clean_res_launch[-400:]
    resume_launch_reqs = [r for r in fx.server.requests if "cleanup-persist-resume-launch" in r.input_texts(role="user")]
    assert len(resume_launch_reqs) == 1, fx.server.requests
    th_mod.assert_markers_in_request(
        resume_launch_reqs[0],
        present=(base_t_marker,),
        absent=(f"{p_ss_tok}_CALL_2", f"{p_ups_tok}_CALL_2", base_u_marker),
    )
    assert len(th_mod.read_jsonl(p_ss_log)) == 1
    assert len(th_mod.read_jsonl(p_ups_log)) == 1

    # 5. Rejected cli exec / cli launch inputs fail closed without residue.
    for bad in (
        ["codex", "cli", "exec", "--on", "SessionStart", ss_cmd, "--trust-hooks", "--output-schema", str(fx.root / "missing.json"), "bad"],
        ["codex", "cli", "launch", "--on", "SessionStart", ss_cmd, "--trust-hooks", "--", "--cloud"],
    ):
        failed = fx.run_cli(binary, bad)
        assert failed.returncode != 0 and not failed.stdout, (bad, failed.stdout, failed.stderr)

    fx.assert_invariants(allow_tui=True)
    assert th_mod.read_jsonl(base_u_log) == [], "Preexisting untrusted hook executed!"
    assert len(th_mod.read_jsonl(base_t_log)) >= 9, th_mod.read_jsonl(base_t_log)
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
            controls=[
                "launch.exec.ephemeral",
                "launch.exec.skip_git_repo_check",
                "launch.exec.strict_config",
                "launch.exec.on",
                "launch.exec.trust_hooks",
            ],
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
