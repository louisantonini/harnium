"""Verify derived cli launch --on EVENT COMMAND (repeatable) and --trust-hooks temporary hooks."""

MEMBERS = ["launch.control.on", "launch.control.trust_hooks"]

import json
from pathlib import Path
import sys
import threading

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "conformance" / "codex"))
import codex_fixture as fx_mod
import temp_hooks_fixture as th_mod

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None


def launch_args(*extra, prompt):
    return [
        "codex",
        "cli",
        "launch",
        *extra,
        "--",
        "--no-daemon",
        "--no-alt-screen",
        prompt,
    ]


with th_mod.TempHooksFixture(default_text="launch-temp-hooks-ok") as fx:
    trace_file = trace_arg if trace_arg is not None else fx.root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    # 1. Help and bindings report expose derived cli launch hook controls.
    help_res = fx.run_cli(binary, ["codex", "cli", "launch", "--help"])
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
        assert entry["command"] == "cli launch", entry
        assert entry["parameter"] is not None, entry

    # 2. Malformed and trust-bypassing / conflicting inputs fail closed before spawning codex.
    bad_cases = [
        launch_args("--trust-hooks", prompt="bad-trust-only"),
        launch_args("--on", "BogusEvent", "echo ok", prompt="bad-event"),
        launch_args("--on", "user_prompt_submit", "echo ok", prompt="bad-case-event"),
        launch_args("--on", "SessionStart", "", prompt="bad-empty-cmd"),
        launch_args("--on", "UserPromptSubmit", "   ", prompt="bad-blank-cmd"),
        launch_args("--on", "SessionStart", "echo\nbad", prompt="bad-newline-cmd"),
        ["codex", "cli", "launch", "--on", "SessionStart"],
        ["codex", "cli", "launch", "--on", "SessionStart", "echo ok", "--", "--dangerously-bypass-hook-trust"],
        ["codex", "cli", "launch", "--on", "SessionStart", "echo ok", "--", "-c", "bypass_hook_trust=true"],
        ["codex", "cli", "launch", "--on", "SessionStart", "echo ok", "--", "-c", "hooks.SessionStart=[]"],
        ["codex", "cli", "launch", "--on", "SessionStart", "echo ok", "--", "--cloud"],
        ["codex", "cli", "launch", "--on", "SessionStart", "echo ok", "--", "--env", "env_1"],
        ["codex", "cli", "launch", "--on", "SessionStart", "echo ok", "--", "--remote", "ws://127.0.0.1:1"],
    ]
    for bad in bad_cases:
        res = fx.run_cli(binary, bad)
        assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout, res.stderr)
    assert len(fx.server.requests) == 0, fx.server.requests

    # 3. Untrusted --on (without --trust-hooks) in real PTY must NOT activate hooks.
    _, u_ss_cmd, u_ss_log, u_ss_marker = fx.make_hook("u_launch_ss", "SessionStart", "UNTRUSTED_LAUNCH_SS", expected_cwd=fx.proj_a)
    _, u_ups_cmd, u_ups_log, u_ups_marker = fx.make_hook("u_launch_ups", "UserPromptSubmit", "UNTRUSTED_LAUNCH_UPS", expected_cwd=fx.proj_a)

    clean_u, alive_u, _ = fx.run_pty_launch(
        binary,
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "launch",
            "--on",
            "SessionStart",
            u_ss_cmd,
            "--on",
            "UserPromptSubmit",
            u_ups_cmd,
            "--",
            "--no-daemon",
            "--no-alt-screen",
            "launch-untrusted-probe",
        ],
        expect_bytes=(b"Hooks need review", b"launch-temp-hooks-ok"),
        send_when_seen=(b"enter confirm", (b"3", b"\r")),
        wait_for_requests=1,
    )
    assert alive_u, clean_u[-400:]
    assert "Hooks need review" in clean_u, clean_u[-400:]
    assert th_mod.read_jsonl(u_ss_log) == [], "Untrusted SessionStart hook executed on launch!"
    assert th_mod.read_jsonl(u_ups_log) == [], "Untrusted UserPromptSubmit hook executed on launch!"
    reqs_u = [r for r in fx.server.requests if "launch-untrusted-probe" in r.input_texts(role="user")]
    assert len(reqs_u) == 1, fx.server.requests
    th_mod.assert_markers_in_request(reqs_u[0], absent=(u_ss_marker, u_ups_marker))
    fx.assert_invariants(allow_tui=True)

    # 4. Repeatable --on SessionStart & UserPromptSubmit with --trust-hooks delivers both markers.
    _, ss_cmd, ss_log, ss_marker = fx.make_hook("t_launch_ss", "SessionStart", "TRUSTED_LAUNCH_SS", expected_cwd=fx.proj_a)
    _, ups_cmd, ups_log, ups_marker = fx.make_hook("t_launch_ups", "UserPromptSubmit", "TRUSTED_LAUNCH_UPS", expected_cwd=fx.proj_a)

    fx.server.clear_requests()
    clean_t, alive_t, _ = fx.run_pty_launch(
        binary,
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "launch",
            "--model",
            fx_mod.DEFAULT_MODEL,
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
            "launch-trusted-probe",
        ],
        expect_bytes=(b"launch-temp-hooks-ok",),
        wait_for_requests=1,
    )
    assert alive_t, clean_t[-400:]
    assert len(th_mod.read_jsonl(ss_log)) == 1
    assert len(th_mod.read_jsonl(ups_log)) == 1
    reqs_t = [r for r in fx.server.requests if "launch-trusted-probe" in r.input_texts(role="user")]
    assert len(reqs_t) == 1, fx.server.requests
    assert reqs_t[0].body.get("model") == fx_mod.DEFAULT_MODEL, reqs_t[0].body
    th_mod.assert_markers_in_request(
        reqs_t[0],
        present=(ss_marker, ups_marker),
        absent=(u_ss_marker, u_ups_marker),
    )
    fx.assert_invariants(allow_tui=True)

    # 5. Fresh same-project and peer-project launches (same CODEX_HOME, no --on) see zero hooks.
    for label, cwd in (("fresh-launch-same", fx.proj_a), ("fresh-launch-peer", fx.proj_b)):
        fx.server.clear_requests()
        clean_f, alive_f, _ = fx.run_pty_launch(
            binary,
            launch_args(prompt=f"{label}-probe"),
            cwd=cwd,
            expect_bytes=(b"launch-temp-hooks-ok",),
            wait_for_requests=1,
        )
        assert alive_f, (label, clean_f[-400:])
        reqs_f = [r for r in fx.server.requests if f"{label}-probe" in r.input_texts(role="user")]
        assert len(reqs_f) == 1
        th_mod.assert_markers_in_request(reqs_f[0], absent=(ss_marker, ups_marker))
    assert len(th_mod.read_jsonl(ss_log)) == 1
    assert len(th_mod.read_jsonl(ups_log)) == 1
    fx.assert_invariants(allow_tui=True)

    trace_records = th_mod.read_jsonl(trace_file)
    assert any(
        r.get("namespace") == "cli"
        and r.get("binding") == "launch.interactive"
        and r.get("outcome") == "handoff_requested"
        and "launch.control.on" in r.get("controls", [])
        for r in trace_records
    ), trace_records
    assert any(
        r.get("namespace") == "cli"
        and r.get("binding") == "launch.interactive"
        and r.get("outcome") == "handoff_requested"
        and {"launch.control.on", "launch.control.trust_hooks"}.issubset(set(r.get("controls", [])))
        for r in trace_records
    ), trace_records

# 6. Concurrent same-project sibling cli launch stays isolated while a hooked cli launch is active.
responder = th_mod.GatedTextResponder("gated-launch-parent-prompt", default_text="gated-launch-ok")
with th_mod.TempHooksFixture(responder=responder) as fx:
    _, ss_cmd, ss_log, ss_marker = fx.make_hook("conc_launch_ss", "SessionStart", "CONC_LAUNCH_SS", expected_cwd=fx.proj_a)
    _, ups_cmd, ups_log, ups_marker = fx.make_hook("conc_launch_ups", "UserPromptSubmit", "CONC_LAUNCH_UPS", expected_cwd=fx.proj_a)

    parent_result = {}

    def run_hooked_parent():
        parent_result["out"] = fx.run_pty_launch(
            binary,
            launch_args(
                "--on", "SessionStart", ss_cmd,
                "--on", "UserPromptSubmit", ups_cmd,
                "--trust-hooks",
                prompt="gated-launch-parent-prompt",
            ),
            cwd=fx.proj_a,
            expect_bytes=(b"gated-launch-ok",),
            wait_for_requests=1,
            timeout=25.0,
        )

    t = threading.Thread(target=run_hooked_parent, daemon=True)
    t.start()
    try:
        assert responder.entered.wait(timeout=15.0), "hooked parent launch never reached Responses endpoint"
        clean_sib, alive_sib, _ = fx.run_pty_launch(
            binary,
            launch_args(prompt="concurrent-launch-sibling-prompt"),
            cwd=fx.proj_a,
            expect_bytes=(b"gated-launch-ok",),
            wait_for_requests=2,
        )
        assert alive_sib, clean_sib[-400:]
    finally:
        responder.release.set()
        t.join(timeout=20.0)

    clean_p, alive_p, _ = parent_result["out"]
    assert alive_p, clean_p[-400:]
    parent_reqs = [r for r in fx.server.requests if "gated-launch-parent-prompt" in r.input_texts(role="user")]
    sibling_reqs = [r for r in fx.server.requests if "concurrent-launch-sibling-prompt" in r.input_texts(role="user")]
    assert len(parent_reqs) == 1 and len(sibling_reqs) == 1, fx.server.requests
    th_mod.assert_markers_in_request(parent_reqs[0], present=(ss_marker, ups_marker))
    th_mod.assert_markers_in_request(sibling_reqs[0], absent=(ss_marker, ups_marker))
    assert len(th_mod.read_jsonl(ss_log)) == 1
    assert len(th_mod.read_jsonl(ups_log)) == 1
    fx.assert_invariants(allow_tui=True)
