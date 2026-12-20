"""Verify derived app-server session start --on EVENT COMMAND and --trust-hooks per-thread hooks."""

MEMBERS = ["session.thread.start.on", "session.thread.start.trust_hooks"]

import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "conformance" / "codex"))
import codex_fixture as fx_mod
import temp_hooks_fixture as th_mod

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None

with th_mod.TempHooksFixture(default_text="daemon-temp-hooks-ok") as fx:
    trace_file = trace_arg if trace_arg is not None else fx.root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    # 1. Bindings report advertises derived inputs for app-server session start.
    caps_res = fx.run_cli(binary, ["codex", "bindings"])
    assert caps_res.returncode == 0, caps_res.stderr
    app_if = json.loads(caps_res.stdout)["result"]["interfaces"]["app-server"]
    for member in MEMBERS:
        entry = app_if[member]
        assert entry["implemented"] is True, entry
        assert entry["native_member"] is None, entry
        assert entry["available"] is None, entry
        assert entry["requires_instance"] is True, entry
        assert entry["command"] == "app-server session start", entry
        assert entry["parameter"] is not None, entry

    # Seed an unrelated untrusted baseline hook in config.toml before snapshotting to verify
    # per-hook trust never trusts unrelated hooks and never modifies config.toml.
    _, base_u_cmd, base_u_log, base_u_marker = fx.make_hook(
        "daemon_baseline_untrusted", "UserPromptSubmit", "DAEMON_BASE_UNTRUSTED", expected_cwd=fx.proj_a
    )
    with fx.config_path.open("a", encoding="utf-8") as cfg:
        cfg.write(
            "\n[[hooks.UserPromptSubmit]]\n\n[[hooks.UserPromptSubmit.hooks]]\n"
            f'type = "command"\ncommand = {json.dumps(base_u_cmd)}\ntimeout = 5\n'
        )
    fx.baseline_config_bytes = fx.config_path.read_bytes()

    with fx.daemon() as daemon, fx.daemon_ws(daemon) as ws:
        # 2. Malformed hook inputs fail closed before creating any thread.
        bad_cases = [
            ["codex", "app-server", "session", "start", "--socket", str(daemon.socket), "--project", str(fx.proj_a), "--trust-hooks"],
            ["codex", "app-server", "session", "start", "--socket", str(daemon.socket), "--project", str(fx.proj_a), "--on", "InvalidEvent", "echo ok"],
            ["codex", "app-server", "session", "start", "--socket", str(daemon.socket), "--project", str(fx.proj_a), "--on", "session_start", "echo ok"],
            ["codex", "app-server", "session", "start", "--socket", str(daemon.socket), "--project", str(fx.proj_a), "--on", "PreToolUse", "echo ok"],
            ["codex", "app-server", "session", "start", "--socket", str(daemon.socket), "--project", str(fx.proj_a), "--on", "SessionStart", ""],
            ["codex", "app-server", "session", "start", "--socket", str(daemon.socket), "--project", str(fx.proj_a), "--on", "UserPromptSubmit", "   "],
            ["codex", "app-server", "session", "start", "--socket", str(daemon.socket), "--project", str(fx.proj_a), "--on", "SessionStart", "echo\nbad"],
        ]
        for bad in bad_cases:
            res = fx.run_cli(binary, bad)
            assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout, res.stderr)

        # 3. Untrusted --on (without --trust-hooks): hooks attach as untrusted and never run.
        _, u_ss_cmd, u_ss_log, u_ss_marker = fx.make_hook("u_d_ss", "SessionStart", "UNTRUSTED_DAEMON_SS", expected_cwd=fx.proj_a)
        _, u_ups_cmd, u_ups_log, u_ups_marker = fx.make_hook("u_d_ups", "UserPromptSubmit", "UNTRUSTED_DAEMON_UPS", expected_cwd=fx.proj_a)

        res_untrusted = fx.run_cli(
            binary,
            [
                "codex",
                f"--trace={trace_file}",
                "app-server",
                "session",
                "start",
                "--socket",
                str(daemon.socket),
                "--project",
                str(fx.proj_a),
                "--on",
                "SessionStart",
                u_ss_cmd,
                "--on",
                "UserPromptSubmit",
                u_ups_cmd,
            ],
        )
        assert res_untrusted.returncode == 0, (res_untrusted.stderr, res_untrusted.stdout)
        u_body = json.loads(res_untrusted.stdout)["result"]
        assert u_body["ephemeral"] is True, u_body
        assert len(u_body["hooks"]) == 2, u_body
        for h in u_body["hooks"]:
            assert h["source"] == "sessionFlags", h
            assert h["trust_status"] == "untrusted", h

        fx.server.clear_requests()
        ws.run_turn(u_body["thread_id"], "daemon-untrusted-turn")
        assert th_mod.read_jsonl(u_ss_log) == [], "Untrusted daemon SessionStart hook executed!"
        assert th_mod.read_jsonl(u_ups_log) == [], "Untrusted daemon UserPromptSubmit hook executed!"
        assert len(fx.server.requests) == 1
        th_mod.assert_markers_in_request(fx.server.requests[0], absent=(u_ss_marker, u_ups_marker, base_u_marker))

        # 4. Trusted repeatable --on SessionStart & UserPromptSubmit + --trust-hooks on existing daemon.
        _, ss_cmd, ss_log, ss_marker = fx.make_hook("t_d_ss", "SessionStart", "TRUSTED_DAEMON_SS", expected_cwd=fx.proj_a)
        _, ups_cmd, ups_log, ups_marker = fx.make_hook("t_d_ups", "UserPromptSubmit", "TRUSTED_DAEMON_UPS", expected_cwd=fx.proj_a)

        res_trusted = fx.run_cli(
            binary,
            [
                "codex",
                f"--trace={trace_file}",
                "app-server",
                "session",
                "start",
                "--socket",
                str(daemon.socket),
                "--project",
                str(fx.proj_a),
                "--model",
                fx_mod.DEFAULT_MODEL,
                "--on",
                "SessionStart",
                ss_cmd,
                "--on",
                "UserPromptSubmit",
                ups_cmd,
                "--trust-hooks",
            ],
        )
        assert res_trusted.returncode == 0, (res_trusted.stderr, res_trusted.stdout)
        t_payload = json.loads(res_trusted.stdout)
        assert t_payload["meta"] == dict(
            harness="codex",
            namespace="app-server",
            binding="session.thread.start",
            implementation="daemon",
            outcome="confirmed",
        )
        t_body = t_payload["result"]
        tid = t_body["thread_id"]
        assert t_body["ephemeral"] is True, t_body
        assert len(t_body["hooks"]) == 2, t_body
        by_event = {h["event"]: h for h in t_body["hooks"]}
        assert set(by_event) == {"SessionStart", "UserPromptSubmit"}, t_body["hooks"]
        for ev_name, cmd_str in (("SessionStart", ss_cmd), ("UserPromptSubmit", ups_cmd)):
            h = by_event[ev_name]
            assert h["command"] == cmd_str, h
            assert h["source"] == "sessionFlags", h
            assert h["enabled"] is True, h
            assert h["trust_status"] == "trusted", h
            assert h["key"] and h["current_hash"], h

        # Daemon hooks/list(threadId) confirms both hooks trusted; daemon-wide cwds omits sessionFlags hooks.
        thread_hooks = ws.hooks_list(thread_id=tid)["data"][0]["hooks"]
        assert [h["trustStatus"] for h in thread_hooks if h["source"] == "sessionFlags"] == ["trusted", "trusted"], thread_hooks
        daemon_wide = ws.hooks_list(cwds=[fx.proj_a, fx.proj_b])["data"]
        for group in daemon_wide:
            assert all(h["source"] != "sessionFlags" for h in group["hooks"]), daemon_wide

        # Turn 1: both SessionStart and UserPromptSubmit run and deliver markers to model.
        fx.server.clear_requests()
        ws.run_turn(tid, "daemon-trusted-turn-1")
        assert len(fx.server.requests) == 1
        th_mod.assert_markers_in_request(
            fx.server.requests[0],
            present=(ss_marker, ups_marker),
            absent=(u_ss_marker, u_ups_marker, base_u_marker),
        )
        assert len(th_mod.read_jsonl(ss_log)) == 1
        assert len(th_mod.read_jsonl(ups_log)) == 1

        # Turn 2: SessionStart does NOT re-run; UserPromptSubmit runs again.
        fx.server.clear_requests()
        ws.run_turn(tid, "daemon-trusted-turn-2")
        assert len(fx.server.requests) == 1
        th_mod.assert_markers_in_request(
            fx.server.requests[0],
            present=(ups_marker,),
            absent=(u_ss_marker, u_ups_marker, base_u_marker),
        )
        assert len(th_mod.read_jsonl(ss_log)) == 1
        assert len(th_mod.read_jsonl(ups_log)) == 2

        # 5. Sibling threads on the SAME running daemon (same proj_a and peer proj_b) stay isolated.
        for label, cwd in (("sibling-same-proj", fx.proj_a), ("sibling-peer-proj", fx.proj_b)):
            sib_tid = ws.call("thread/start", {"cwd": str(cwd), "ephemeral": True})["thread"]["id"]
            sib_hooks = ws.hooks_list(thread_id=sib_tid)["data"][0]["hooks"]
            assert all(h["source"] != "sessionFlags" for h in sib_hooks), sib_hooks
            fx.server.clear_requests()
            _, sib_notifs = ws.run_turn(sib_tid, f"{label}-probe")
            assert not th_mod.hook_notifications(sib_notifs, "hook/completed", "sessionStart", thread_id=sib_tid)
            assert not th_mod.hook_notifications(sib_notifs, "hook/completed", "userPromptSubmit", thread_id=sib_tid)
            assert len(fx.server.requests) == 1
            th_mod.assert_markers_in_request(
                fx.server.requests[0],
                absent=(ss_marker, ups_marker, u_ss_marker, u_ups_marker, base_u_marker),
            )

    assert th_mod.read_jsonl(base_u_log) == [], "Unrelated baseline untrusted hook was activated!"
    assert len(th_mod.read_jsonl(ss_log)) == 1
    assert len(th_mod.read_jsonl(ups_log)) == 2
    assert th_mod.rollout_files(fx.codex_home) == {}
    fx.assert_invariants()
    th_mod.assert_trace_has(
        trace_file,
        dict(
            harness="codex",
            namespace="app-server",
            binding="session.thread.start",
            implementation="daemon",
            outcome="confirmed",
            controls=["session.thread.start.on"],
        ),
    )
    th_mod.assert_trace_has(
        trace_file,
        dict(
            harness="codex",
            namespace="app-server",
            binding="session.thread.start",
            implementation="daemon",
            outcome="confirmed",
            controls=["session.thread.start.on", "session.thread.start.trust_hooks"],
        ),
    )
