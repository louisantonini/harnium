"""Cleanup check for daemon app-server session start temporary hooks: sibling isolation and daemon restart with same home."""

MEMBERS = [
    "session.thread.start",
    "session.thread.start.on",
    "session.thread.start.trust_hooks",
]

import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
REPO_ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO_ROOT / "conformance" / "codex"))
import temp_hooks_fixture as th_mod

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None

with th_mod.TempHooksFixture(default_text="cleanup-daemon-temp-hooks-ok") as fx:
    trace_file = trace_arg if trace_arg is not None else fx.root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    _, ss_cmd, ss_log, ss_marker = fx.make_hook("dcln_ss", "SessionStart", "CLEANUP_DAEMON_SS", expected_cwd=fx.proj_a)
    _, ups_cmd, ups_log, ups_marker = fx.make_hook("dcln_ups", "UserPromptSubmit", "CLEANUP_DAEMON_UPS", expected_cwd=fx.proj_a)

    for idx, forced in enumerate((False, True)):
        with fx.daemon(force_exit=forced) as daemon, fx.daemon_ws(daemon) as ws:
            res = fx.run_cli(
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
                    ss_cmd,
                    "--on",
                    "UserPromptSubmit",
                    ups_cmd,
                    "--trust-hooks",
                ],
            )
            assert res.returncode == 0, (forced, res.stderr, res.stdout)
            tid = json.loads(res.stdout)["result"]["thread_id"]

            fx.server.clear_requests()
            ws.run_turn(tid, f"cleanup-hooked-turn-{idx}")
            assert len(fx.server.requests) == 1
            th_mod.assert_markers_in_request(fx.server.requests[0], present=(ss_marker, ups_marker))

            # Sibling thread on the same running daemon never inherits temporary hooks.
            sib_tid = ws.call("thread/start", {"cwd": str(fx.proj_a), "ephemeral": True})["thread"]["id"]
            fx.server.clear_requests()
            ws.run_turn(sib_tid, f"cleanup-sibling-turn-{idx}")
            assert len(fx.server.requests) == 1
            th_mod.assert_markers_in_request(fx.server.requests[0], absent=(ss_marker, ups_marker))

            # Daemon-wide hooks/list stays clean.
            for group in ws.hooks_list(cwds=[fx.proj_a, fx.proj_b])["data"]:
                assert all(h["source"] != "sessionFlags" for h in group["hooks"]), group

        # Fresh daemon on the same CODEX_HOME after normal/forced shutdown must have zero hook residue.
        with fx.daemon() as fresh, fx.daemon_ws(fresh) as fresh_ws:
            for group in fresh_ws.hooks_list(cwds=[fx.proj_a, fx.proj_b])["data"]:
                assert all(h["source"] != "sessionFlags" for h in group["hooks"]), group
            fresh_tid = fresh_ws.call("thread/start", {"cwd": str(fx.proj_a), "ephemeral": True})["thread"]["id"]
            fx.server.clear_requests()
            fresh_ws.run_turn(fresh_tid, f"cleanup-fresh-daemon-turn-{idx}")
            assert len(fx.server.requests) == 1
            th_mod.assert_markers_in_request(fx.server.requests[0], absent=(ss_marker, ups_marker))

        fx.assert_invariants()

    assert len(th_mod.read_jsonl(ss_log)) == 2
    assert len(th_mod.read_jsonl(ups_log)) == 2
    assert th_mod.rollout_files(fx.codex_home) == {}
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
