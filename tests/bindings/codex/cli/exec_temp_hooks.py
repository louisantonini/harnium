"""Verify derived cli exec --on EVENT COMMAND (repeatable) and --trust-hooks temporary hooks."""

MEMBERS = ["launch.exec.on", "launch.exec.trust_hooks"]

import json
from pathlib import Path
import sys
import threading

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "conformance" / "codex"))
import temp_hooks_fixture as th_mod

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None


def exec_args(*extra, prompt):
    return [
        "codex",
        "cli",
        "exec",
        "--ephemeral",
        "--skip-git-repo-check",
        "--strict-config",
        "--sandbox",
        "read-only",
        *extra,
        prompt,
    ]


with th_mod.TempHooksFixture(default_text="exec-temp-hooks-ok") as fx:
    trace_file = trace_arg if trace_arg is not None else fx.root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    # 1. Help and bindings report expose derived cli exec hook controls.
    help_res = fx.run_cli(binary, ["codex", "cli", "exec", "--help"])
    assert help_res.returncode == 0, help_res.stderr
    assert "--on <EVENT> <COMMAND>" in help_res.stdout, help_res.stdout
    assert "--trust-hooks" in help_res.stdout, help_res.stdout

    caps_res = fx.run_cli(binary, ["codex", "bindings"])
    assert caps_res.returncode == 0, caps_res.stderr
    cli_if = json.loads(caps_res.stdout)["result"]["interfaces"]["cli"]
    for member in MEMBERS:
        entry = cli_if[member]
        assert entry["implemented"] is True, entry
        assert entry["available"] is True, entry
        assert entry["native_member"] is None, entry
        assert entry["command"] == "cli exec", entry
        assert entry["parameter"] is not None, entry

    # 2. Malformed inputs fail closed without hitting the model endpoint or modifying files.
    bad_cases = [
        exec_args("--trust-hooks", prompt="bad-trust-only"),
        exec_args("--on", "BogusEvent", "echo ok", prompt="bad-event"),
        exec_args("--on", "session_start", "echo ok", prompt="bad-case-event"),
        exec_args("--on", "PreToolUse", "echo ok", prompt="unsupported-event"),
        exec_args("--on", "SessionStart", "", prompt="bad-empty-cmd"),
        exec_args("--on", "SessionStart", "   \t ", prompt="bad-blank-cmd"),
        exec_args("--on", "SessionStart", "echo\nbad", prompt="bad-newline-cmd"),
        ["codex", "cli", "exec", "--on", "SessionStart"],
    ]
    for bad in bad_cases:
        res = fx.run_cli(binary, bad)
        assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout, res.stderr)
    assert len(fx.server.requests) == 0, fx.server.requests

    # 3. Untrusted --on (without --trust-hooks) must NOT activate hooks or deliver markers.
    _, u_ss_cmd, u_ss_log, u_ss_marker = fx.make_hook("u_exec_ss", "SessionStart", "UNTRUSTED_EXEC_SS", expected_cwd=fx.proj_a)
    _, u_ups_cmd, u_ups_log, u_ups_marker = fx.make_hook("u_exec_ups", "UserPromptSubmit", "UNTRUSTED_EXEC_UPS", expected_cwd=fx.proj_a)

    res_untrusted = fx.run_cli(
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
            u_ss_cmd,
            "--on",
            "UserPromptSubmit",
            u_ups_cmd,
            "exec-untrusted-probe",
        ],
    )
    assert res_untrusted.returncode == 0, (res_untrusted.returncode, res_untrusted.stderr, res_untrusted.stdout)
    assert th_mod.read_jsonl(u_ss_log) == [], "Untrusted SessionStart hook executed!"
    assert th_mod.read_jsonl(u_ups_log) == [], "Untrusted UserPromptSubmit hook executed!"
    assert len(fx.server.requests) == 1
    th_mod.assert_markers_in_request(fx.server.requests[0], absent=(u_ss_marker, u_ups_marker))
    fx.assert_invariants()

    # 4. Repeatable --on SessionStart & UserPromptSubmit with explicit --trust-hooks delivers both markers.
    _, ss_cmd, ss_log, ss_marker = fx.make_hook("t_exec_ss", "SessionStart", "TRUSTED_EXEC_SS", expected_cwd=fx.proj_a)
    _, ups_cmd, ups_log, ups_marker = fx.make_hook("t_exec_ups", "UserPromptSubmit", "TRUSTED_EXEC_UPS", expected_cwd=fx.proj_a)

    fx.server.clear_requests()
    res_trusted = fx.run_cli(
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
            "exec-trusted-probe",
        ],
    )
    assert res_trusted.returncode == 0, (res_trusted.returncode, res_trusted.stderr, res_trusted.stdout)
    trusted_body = json.loads(res_trusted.stdout)["result"]
    assert trusted_body["status"] == "completed" and trusted_body["thread_id"], trusted_body

    ss_entries = th_mod.read_jsonl(ss_log)
    ups_entries = th_mod.read_jsonl(ups_log)
    assert len(ss_entries) == 1, ss_entries
    assert len(ups_entries) == 1, ups_entries
    assert len(fx.server.requests) == 1
    th_mod.assert_markers_in_request(
        fx.server.requests[0],
        present=(ss_marker, ups_marker),
        absent=(u_ss_marker, u_ups_marker),
    )
    assert th_mod.rollout_files(fx.codex_home) == {}
    fx.assert_invariants()

    # 5. Fresh same-project and peer-project launches (same CODEX_HOME, no --on) see zero hooks.
    for label, cwd in (("fresh-same-proj", fx.proj_a), ("fresh-peer-proj", fx.proj_b)):
        fx.server.clear_requests()
        res_fresh = fx.run_cli(binary, exec_args(prompt=f"{label}-probe"), cwd=cwd)
        assert res_fresh.returncode == 0, (label, res_fresh.stderr)
        assert len(fx.server.requests) == 1
        th_mod.assert_markers_in_request(fx.server.requests[0], absent=(ss_marker, ups_marker))
    assert len(th_mod.read_jsonl(ss_log)) == 1
    assert len(th_mod.read_jsonl(ups_log)) == 1
    fx.assert_invariants()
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
            ],
        ),
    )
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

# 6. Concurrent same-project sibling launch stays isolated while a hooked cli exec is in-flight,
#    and explicit per-hook trust never trusts an unrelated untrusted hook in baseline config.toml.
responder = th_mod.GatedTextResponder("gated-exec-parent-prompt", default_text="gated-exec-ok")
with th_mod.TempHooksFixture(responder=responder) as fx:
    _, base_u_cmd, base_u_log, base_u_marker = fx.make_hook(
        "baseline_untrusted", "UserPromptSubmit", "BASELINE_UNTRUSTED", expected_cwd=fx.proj_a
    )
    with fx.config_path.open("a", encoding="utf-8") as cfg:
        cfg.write(
            "\n[[hooks.UserPromptSubmit]]\n\n[[hooks.UserPromptSubmit.hooks]]\n"
            f'type = "command"\ncommand = {json.dumps(base_u_cmd)}\ntimeout = 5\n'
        )
    fx.baseline_config_bytes = fx.config_path.read_bytes()

    _, ss_cmd, ss_log, ss_marker = fx.make_hook("conc_ss", "SessionStart", "CONC_EXEC_SS", expected_cwd=fx.proj_a)
    _, ups_cmd, ups_log, ups_marker = fx.make_hook("conc_ups", "UserPromptSubmit", "CONC_EXEC_UPS", expected_cwd=fx.proj_a)

    parent_out = {}

    def run_parent():
        parent_out["res"] = fx.run_cli(
            binary,
            exec_args(
                "--on", "SessionStart", ss_cmd,
                "--on", "UserPromptSubmit", ups_cmd,
                "--trust-hooks",
                prompt="gated-exec-parent-prompt",
            ),
            cwd=fx.proj_a,
        )

    t = threading.Thread(target=run_parent, daemon=True)
    t.start()
    try:
        assert responder.entered.wait(timeout=15.0), "hooked parent exec never reached Responses endpoint"
        res_sibling = fx.run_cli(binary, exec_args(prompt="concurrent-exec-sibling-prompt"), cwd=fx.proj_a)
        assert res_sibling.returncode == 0, res_sibling.stderr
    finally:
        responder.release.set()
        t.join(timeout=15.0)

    assert parent_out["res"].returncode == 0, (parent_out["res"].returncode, parent_out["res"].stderr)
    parent_reqs = [r for r in fx.server.requests if "gated-exec-parent-prompt" in r.input_texts(role="user")]
    sibling_reqs = [r for r in fx.server.requests if "concurrent-exec-sibling-prompt" in r.input_texts(role="user")]
    assert len(parent_reqs) == 1 and len(sibling_reqs) == 1, fx.server.requests
    th_mod.assert_markers_in_request(parent_reqs[0], present=(ss_marker, ups_marker), absent=(base_u_marker,))
    th_mod.assert_markers_in_request(sibling_reqs[0], absent=(ss_marker, ups_marker, base_u_marker))
    assert th_mod.read_jsonl(base_u_log) == [], "Unrelated baseline untrusted hook was activated!"
    assert len(th_mod.read_jsonl(ss_log)) == 1
    assert len(th_mod.read_jsonl(ups_log)) == 1
    fx.assert_invariants()
