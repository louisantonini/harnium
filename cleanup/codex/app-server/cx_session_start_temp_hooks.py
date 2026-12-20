"""Cleanup check for daemon app-server session start temporary hooks: concurrent isolation, abort/disconnect, failed trust cleanup, intended persistence, and daemon restart."""

MEMBERS = [
    "session.thread.start",
    "session.thread.start.on",
    "session.thread.start.trust_hooks",
]

import json
from pathlib import Path
import sys
import threading

sys.dont_write_bytecode = True
REPO_ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO_ROOT / "conformance" / "codex"))
import temp_hooks_fixture as th_mod

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None

responder = th_mod.GatedTextResponder("daemon-hold-turn", default_text="cleanup-daemon-temp-hooks-ok")
with th_mod.TempHooksFixture(responder=responder) as fx:
    trace_file = trace_arg if trace_arg is not None else fx.root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    # Seed both a preexisting untrusted hook and a preexisting trusted persistent hook
    # to prove temporary daemon hooks never trust unrelated hooks and preserve intended persistence.
    _, base_u_cmd, base_u_log, base_u_marker = fx.make_hook("dcln_base_u", "UserPromptSubmit", "DCLN_BASE_UNTRUSTED")
    _, base_t_cmd, base_t_log, base_t_marker = fx.make_hook("dcln_base_t", "UserPromptSubmit", "DCLN_BASE_TRUSTED")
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

    _, ss_cmd, ss_log, ss_marker = fx.make_hook("dcln_ss", "SessionStart", "CLEANUP_DAEMON_SS", expected_cwd=fx.proj_a)
    _, ups_cmd, ups_log, ups_marker = fx.make_hook("dcln_ups", "UserPromptSubmit", "CLEANUP_DAEMON_UPS", expected_cwd=fx.proj_a)
    _, ss2_cmd, ss2_log, ss2_marker = fx.make_hook("dcln_ss2", "SessionStart", "CLEANUP_DAEMON_SS2", expected_cwd=fx.proj_b)
    _, ups2_cmd, ups2_log, ups2_marker = fx.make_hook("dcln_ups2", "UserPromptSubmit", "CLEANUP_DAEMON_UPS2", expected_cwd=fx.proj_b)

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

            if not forced:
                # Normal daemon cycle: gated in-flight turn + concurrent siblings on same/peer project + second hooked thread.
                responder.entered.clear()
                responder.release.clear()
                fx.server.clear_requests()
                hold_err = []

                def run_held():
                    try:
                        with fx.daemon_ws(daemon) as hold_ws:
                            hold_ws.run_turn(tid, "daemon-hold-turn")
                    except Exception as exc:  # pragma: no cover - surfaced below
                        hold_err.append(exc)

                holder = threading.Thread(target=run_held, daemon=True)
                holder.start()
                try:
                    assert responder.entered.wait(timeout=15.0), "hooked daemon turn never reached Responses endpoint"

                    # Sibling threads on proj_a and proj_b while hooked turn is in-flight.
                    for sib_cwd in (fx.proj_a, fx.proj_b):
                        sib_tid = ws.call("thread/start", {"cwd": str(sib_cwd), "ephemeral": True})["thread"]["id"]
                        sib_hooks = ws.hooks_list(thread_id=sib_tid)["data"][0]["hooks"]
                        assert all(h["source"] != "sessionFlags" for h in sib_hooks), sib_hooks
                        ws.run_turn(sib_tid, f"cleanup-conc-sib-{sib_cwd.name}")
                        sib_reqs = [r for r in fx.server.requests if f"cleanup-conc-sib-{sib_cwd.name}" in r.input_texts(role="user")]
                        assert len(sib_reqs) == 1, fx.server.requests
                        th_mod.assert_markers_in_request(
                            sib_reqs[0],
                            present=(base_t_marker,),
                            absent=(ss_marker, ups_marker, base_u_marker),
                        )

                    # Concurrent second hooked thread on proj_b with distinct temporary hooks stays isolated from tid.
                    res2 = fx.run_cli(
                        binary,
                        [
                            "codex", "app-server", "session", "start",
                            "--socket", str(daemon.socket),
                            "--project", str(fx.proj_b),
                            "--on", "SessionStart", ss2_cmd,
                            "--on", "UserPromptSubmit", ups2_cmd,
                            "--trust-hooks",
                        ],
                    )
                    assert res2.returncode == 0, res2.stderr
                    tid2 = json.loads(res2.stdout)["result"]["thread_id"]
                    ws.run_turn(tid2, "cleanup-conc-hooked-2")
                    reqs2 = [r for r in fx.server.requests if "cleanup-conc-hooked-2" in r.input_texts(role="user")]
                    assert len(reqs2) == 1, fx.server.requests
                    th_mod.assert_markers_in_request(
                        reqs2[0],
                        present=(ss2_marker, ups2_marker, base_t_marker),
                        absent=(ss_marker, ups_marker, base_u_marker),
                    )
                finally:
                    responder.release.set()
                    holder.join(timeout=15.0)
                assert not hold_err, hold_err
                held_reqs = [r for r in fx.server.requests if "daemon-hold-turn" in r.input_texts(role="user")]
                assert len(held_reqs) == 1, fx.server.requests
                th_mod.assert_markers_in_request(
                    held_reqs[0],
                    present=(ss_marker, ups_marker, base_t_marker),
                    absent=(ss2_marker, ups2_marker, base_u_marker),
                )
            else:
                # Forced daemon cycle: complete one turn, then test turn/interrupt + abrupt WS disconnect + failed trust start.
                responder.entered.clear()
                responder.release.set()
                fx.server.clear_requests()
                ws.run_turn(tid, f"cleanup-hooked-turn-{idx}")
                assert len(fx.server.requests) == 1
                th_mod.assert_markers_in_request(
                    fx.server.requests[0],
                    present=(ss_marker, ups_marker, base_t_marker),
                    absent=(base_u_marker,),
                )

                # Abrupt turn/interrupt + WS disconnect mid-turn on a hooked thread must not leak hooks to sibling.
                res_abort = fx.run_cli(
                    binary,
                    [
                        "codex", "app-server", "session", "start",
                        "--socket", str(daemon.socket),
                        "--project", str(fx.proj_a),
                        "--on", "SessionStart", ss_cmd,
                        "--on", "UserPromptSubmit", ups_cmd,
                        "--trust-hooks",
                    ],
                )
                assert res_abort.returncode == 0, res_abort.stderr
                abort_tid = json.loads(res_abort.stdout)["result"]["thread_id"]
                responder.entered.clear()
                responder.release.clear()
                with fx.daemon_ws(daemon) as abort_ws:
                    abort_turn = abort_ws.call(
                        "turn/start",
                        {"threadId": abort_tid, "input": [{"type": "text", "text": "daemon-hold-turn"}]},
                    )["turn"]["id"]
                    assert responder.entered.wait(timeout=15.0), "aborted turn never reached Responses endpoint"
                    abort_ws.call("turn/interrupt", {"threadId": abort_tid, "turnId": abort_turn})
                responder.release.set()

                sib_after_abort = ws.call("thread/start", {"cwd": str(fx.proj_a), "ephemeral": True})["thread"]["id"]
                fx.server.clear_requests()
                ws.run_turn(sib_after_abort, "cleanup-sibling-after-abort")
                sib_reqs = [r for r in fx.server.requests if "cleanup-sibling-after-abort" in r.input_texts(role="user")]
                assert len(sib_reqs) == 1
                th_mod.assert_markers_in_request(
                    sib_reqs[0],
                    present=(base_t_marker,),
                    absent=(ss_marker, ups_marker, base_u_marker),
                )

                # Failed session start AFTER dry-run trust resolution (bad socket) must leave config & daemon clean.
                failed_start = fx.run_cli(
                    binary,
                    [
                        "codex", "app-server", "session", "start",
                        "--socket", str(fx.root / "missing.sock"),
                        "--project", str(fx.proj_a),
                        "--on", "SessionStart", ss_cmd,
                        "--trust-hooks",
                    ],
                )
                assert failed_start.returncode != 0 and not failed_start.stdout

            # Daemon-wide hooks/list stays clean of sessionFlags.
            for group in ws.hooks_list(cwds=[fx.proj_a, fx.proj_b])["data"]:
                assert all(h["source"] != "sessionFlags" for h in group["hooks"]), group

        # Fresh daemon on the same CODEX_HOME after normal/forced shutdown has zero sessionFlags residue
        # while preserving intended persistence of the baseline trusted hook.
        with fx.daemon() as fresh, fx.daemon_ws(fresh) as fresh_ws:
            for group in fresh_ws.hooks_list(cwds=[fx.proj_a, fx.proj_b])["data"]:
                assert all(h["source"] != "sessionFlags" for h in group["hooks"]), group
            fresh_tid = fresh_ws.call("thread/start", {"cwd": str(fx.proj_a), "ephemeral": True})["thread"]["id"]
            fx.server.clear_requests()
            fresh_ws.run_turn(fresh_tid, f"cleanup-fresh-daemon-turn-{idx}")
            assert len(fx.server.requests) == 1
            th_mod.assert_markers_in_request(
                fx.server.requests[0],
                present=(base_t_marker,),
                absent=(ss_marker, ups_marker, ss2_marker, ups2_marker, base_u_marker),
            )

        fx.assert_invariants()

    assert th_mod.read_jsonl(base_u_log) == [], "Preexisting untrusted hook executed!"
    assert len(th_mod.read_jsonl(base_t_log)) >= 7, th_mod.read_jsonl(base_t_log)
    assert len(th_mod.read_jsonl(ss_log)) == 3
    assert len(th_mod.read_jsonl(ups_log)) == 3
    assert len(th_mod.read_jsonl(ss2_log)) == 1
    assert len(th_mod.read_jsonl(ups2_log)) == 1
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
