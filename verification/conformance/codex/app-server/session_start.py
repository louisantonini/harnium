"""Scoped Codex app-server session start conformance: ephemeral thread creation on existing daemon."""

MEMBERS = ["session.thread.start"]

import json
import os
from pathlib import Path
import sys

sys.dont_write_bytecode = True
import verification.fixtures.codex.codex_fixture as fx_mod

import verification.fixtures.codex.temp_hooks_fixture as th_mod


REVISION = os.environ["HARNCTL_TARGET_REVISION"]

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None

with th_mod.TempHooksFixture(default_text="session-start-ok") as fx:
    trace_file = trace_arg if trace_arg is not None else fx.root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    # 1. Help and bindings report advertise session.thread.start as native daemon edit binding.
    help_res = fx.run_cli(binary, ["codex", "--trace", "app-server", "session", "start", "--help"])
    assert help_res.returncode == 0, help_res.stderr
    assert "Usage: harnctl codex app-server session start" in help_res.stdout, help_res.stdout
    for flag in ("--socket <PATH>", "--project <DIR>", "--model <MODEL>", "--on <EVENT> <COMMAND>", "--trust-hooks"):
        assert flag in help_res.stdout, (flag, help_res.stdout)
    assert not help_res.stderr

    caps_res = fx.run_cli(binary, ["codex", "bindings"])
    assert caps_res.returncode == 0, caps_res.stderr
    caps = json.loads(caps_res.stdout)["result"]
    entry = caps["interfaces"]["app-server"]["session.thread.start"]
    assert entry["implemented"] is True, entry
    assert entry["native_member"] == "session.thread.start", entry
    assert entry["available"] is None, entry
    assert entry["requires_instance"] is True, entry
    assert entry["command"] == "app-server session start", entry
    assert entry["implementation"]["id"] == "daemon", entry
    assert entry["implementation"]["mechanism"] == "unix-socket", entry
    assert entry["contract"]["effect"] == "edit", entry
    assert caps["commands"]["app-server session start"] == "session.thread.start"

    # 2. Malformed inputs and missing socket fail closed and never auto-start a daemon.
    missing_sock = fx.root / "missing.sock"
    not_a_dir = fx.root / "not_a_dir.txt"
    not_a_dir.write_text("file", encoding="utf-8")
    bad_cases = [
        ["codex", "app-server", "session", "start", "--project", str(fx.proj_a)],
        ["codex", "app-server", "session", "start", "--socket", str(missing_sock)],
        ["codex", "app-server", "session", "start", "--socket", str(missing_sock), "--project", str(fx.proj_a)],
        ["codex", "app-server", "session", "start", "--socket", str(missing_sock), "--project", str(fx.root / "no-proj")],
        ["codex", "app-server", "session", "start", "--socket", str(missing_sock), "--project", str(not_a_dir)],
        ["codex", "app-server", "session", "start", "--socket", str(missing_sock), "--project", str(fx.proj_a), "--model", ""],
        ["codex", "app-server", "session", "start", "--socket", str(missing_sock), "--project", str(fx.proj_a), "--model", "bad model"],
        ["codex", "app-server", "session", "start", "--socket", str(missing_sock), "--project", str(fx.proj_a), "--trust-hooks"],
    ]
    for bad in bad_cases:
        res = fx.run_cli(binary, bad)
        assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout, res.stderr)
    assert not missing_sock.exists() and not missing_sock.is_symlink()

    # 3. Create ephemeral thread on existing isolated daemon and confirm behavior and isolation.
    with fx.daemon() as daemon, fx.daemon_ws(daemon) as ws:
        # Bad inputs against a live socket are also rejected cleanly before thread/start.
        live_bad_cases = [
            ["codex", "app-server", "session", "start", "--socket", str(daemon.socket), "--project", str(fx.root / "missing")],
            ["codex", "app-server", "session", "start", "--socket", str(daemon.socket), "--project", str(fx.proj_a), "--model", "-bad"],
            ["codex", "app-server", "session", "start", "--socket", str(daemon.socket), "--project", str(fx.proj_a), "--trust-hooks"],
        ]
        for bad in live_bad_cases:
            res = fx.run_cli(binary, bad)
            assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout, res.stderr)

        start_res = fx.run_cli(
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
            ],
        )
        assert start_res.returncode == 0, (start_res.stderr, start_res.stdout)
        assert not start_res.stderr, start_res.stderr
        payload = json.loads(start_res.stdout)
        expected_meta = dict(
            harness="codex",
            namespace="app-server",
            binding="session.thread.start",
            implementation="daemon",
            outcome="confirmed",
        )
        assert payload["meta"] == expected_meta, payload["meta"]

        result = payload["result"]
        tid = result["thread_id"]
        assert isinstance(tid, str) and tid, result
        assert Path(result["project"]).resolve() == fx.proj_a.resolve(), result
        assert result["ephemeral"] is True, result
        assert result["hooks"] == [], result
        assert result["daemon"]["version"] == REVISION, result
        assert Path(result["daemon"]["codex_home"]).resolve() == fx.codex_home.resolve(), result
        assert Path(result["daemon"]["socket"]).resolve() == daemon.socket.resolve(), result

        # Thread is loaded and ephemeral on the daemon; response preserves full ThreadStartResponse.
        read_res = ws.call("thread/read", {"threadId": tid, "includeTurns": False})
        assert read_res["thread"]["id"] == tid, read_res
        assert read_res["thread"]["ephemeral"] is True, read_res
        assert Path(read_res["thread"]["cwd"]).resolve() == fx.proj_a.resolve(), read_res
        resp = result["response"]
        assert resp["model"] == fx_mod.DEFAULT_MODEL, resp
        assert resp["modelProvider"] == read_res["thread"]["modelProvider"], resp
        assert Path(resp["cwd"]).resolve() == fx.proj_a.resolve(), resp
        for key in (
            "approvalPolicy",
            "approvalsReviewer",
            "sandbox",
            "activePermissionProfile",
            "disabledPluginIds",
            "instructionSources",
            "runtimeWorkspaceRoots",
            "multiAgentMode",
            "serviceTier",
            "reasoningEffort",
        ):
            assert key in resp, (key, resp)
        for field in (
            "id",
            "ephemeral",
            "model",
            "modelProvider",
            "cliVersion",
            "source",
            "historyMode",
            "canAcceptDirectInput",
            "status",
            "turns",
        ):
            assert resp["thread"][field] == read_res["thread"][field], (field, resp["thread"], read_res["thread"])
        assert Path(resp["thread"]["cwd"]).resolve() == fx.proj_a.resolve(), resp["thread"]

        # Running a turn delivers user prompt to loopback Responses server with selected model.
        fx.server.clear_requests()
        _, notifs = ws.run_turn(tid, "session-start-turn-probe")
        assert not th_mod.hook_notifications(notifs, "hook/completed", "sessionStart"), notifs
        assert len(fx.server.requests) == 1, fx.server.requests
        req = fx.server.requests[0]
        assert req.body.get("model") == fx_mod.DEFAULT_MODEL, req.body
        assert "session-start-turn-probe" in req.input_texts(role="user"), req.input_texts()
        assert "authorization" not in req.headers, req.headers

        # Sibling thread on peer project in same daemon remains isolated.
        sibling = ws.call("thread/start", {"cwd": str(fx.proj_b), "ephemeral": True})["thread"]["id"]
        fx.server.clear_requests()
        ws.run_turn(sibling, "sibling-peer-probe")
        assert len(fx.server.requests) == 1
        assert "session-start-turn-probe" not in json.dumps(fx.server.requests[0].body)

    assert th_mod.rollout_files(fx.codex_home) == {}, "ephemeral threads must not write rollout files"
    fx.assert_invariants()
    th_mod.assert_trace_has(
        trace_file,
        dict(
            harness="codex",
            namespace="app-server",
            binding="session.thread.start",
            implementation="daemon",
            outcome="confirmed",
            controls=[],
        ),
    )
