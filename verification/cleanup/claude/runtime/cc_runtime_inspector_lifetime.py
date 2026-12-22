"""Cleanup check for Claude runtime inspector lifetime, socket ownership, sibling isolation, reattachment, and observer interruption."""

MEMBERS = [
    "turn.observe",
    "queue.observe",
    "subagents.observe",
    "prompt.hold",
    "prompt.hold.backspace",
]

import json
import os
from pathlib import Path
import signal
import stat
import subprocess
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from verification.fixtures.claude.inspector_fixture import (
    HARNCTL_RAW,
    InspectorProbe,
    LoopbackMessagesServer,
    REVISION,
    TRACE_ARG,
    WRAP_SUBSCRIBE,
    assert_new_receipt,
    harnctl_with_trace,
    invoke,
    invoke_json,
    launch_pty,
    managed_tui,
    next_ndjson,
    probe_renderer,
    read_trace_lines,
)
from verification.fixtures.claude.process_fixture import (
    cleanup_process_tree,
    collect_survivors,
    descendants_of,
    is_gone,
    pgid_alive,
    ps_info,
    terminate_owned_children,
)

SCRIPT_DEADLINE_S = 140
ALLOWED_NATIVE_HELPER_ARGS = "caffeinate -i -t 300"


def verify_socket_fails_closed(cwd: Path, env: dict, sock_path: Path) -> None:
    b = invoke_json(cwd, env, "bindings", "--socket", str(sock_path))
    assert b["interfaces"]["runtime"]["draft"]["available"] is False, b["interfaces"]["runtime"]["draft"]
    assert invoke(cwd, env, "runtime", "inspect", "draft", "--socket", str(sock_path), check=False).returncode != 0
    reuse = invoke(cwd, env, "cli", "launch", "--inspect-socket", str(sock_path), check=False)
    assert reuse.returncode != 0 and "unused" in reuse.stderr, (reuse.returncode, reuse.stderr)


def verify_leftover_socket(cwd: Path, env: dict, sock_path: Path) -> None:
    """On macOS arm64 Claude 2.1.332, target exits leave an unreachable socket file; verify non-reuse without mutation."""
    st = sock_path.lstat()
    assert stat.S_ISSOCK(st.st_mode) and st.st_uid == os.geteuid(), st
    before = (st.st_ino, st.st_mode, st.st_mtime_ns)
    verify_socket_fails_closed(cwd, env, sock_path)
    st_after = sock_path.lstat()
    assert (st_after.st_ino, st_after.st_mode, st_after.st_mtime_ns) == before, "reuse check mutated leftover socket"


def verify_socket_ownership_and_prelaunch(root: Path, project: Path, env: dict, srv: LoopbackMessagesServer) -> None:
    req_before = srv.snapshot_len()
    pub_dir = root / "public_dir"
    pub_dir.mkdir(mode=0o755)
    os.chmod(pub_dir, 0o755)
    res_pub = invoke(project, env, "cli", "launch", "--inspect-socket", str(pub_dir / "bad.sock"), check=False)
    assert res_pub.returncode != 0 and "private (0700)" in res_pub.stderr, res_pub.stderr
    assert not (pub_dir / "bad.sock").exists()

    existing_file = root / "existing.sock"
    existing_file.write_bytes(b"keep-bytes")
    res_exist = invoke(project, env, "cli", "launch", "--inspect-socket", str(existing_file), check=False)
    assert res_exist.returncode != 0 and "unused" in res_exist.stderr, res_exist.stderr
    assert existing_file.read_bytes() == b"keep-bytes"
    assert invoke(project, env, "runtime", "inspect", "draft", "--socket", str(existing_file), check=False).returncode != 0

    long_sock = root / ("a" * 100 + ".sock")
    res_long = invoke(project, env, "cli", "launch", "--inspect-socket", str(long_sock), check=False)
    assert res_long.returncode != 0, res_long.stderr

    bad_char_sock = root / "bad$char.sock"
    res_char = invoke(project, env, "cli", "launch", "--inspect-socket", str(bad_char_sock), check=False)
    assert res_char.returncode != 0, res_char.stderr

    assert srv.snapshot_len() == req_before


def verify_pre_ready_startup_loss(root: Path, project: Path, env: dict) -> None:
    for idx, (wait_sock, mode) in enumerate(
        ((False, "sigterm"), (False, "sigkill"), (True, "sigterm"), (True, "sigkill"), (True, "disconnect"))
    ):
        sock = root / f"pre-{idx}.sock"
        proc, master, _, _, stop_drain, drainer = launch_pty(project, env, sock=sock)
        tracked: list[dict] = []
        master_open = True
        try:
            if wait_sock:
                sock_deadline = time.monotonic() + 5.0
                while time.monotonic() < sock_deadline and not sock.exists():
                    assert proc.poll() is None, f"pre-ready {mode} exited before socket bind"
                    time.sleep(0.01)
                assert sock.exists(), f"socket did not appear within 5s for pre-ready {mode}"
                tracked = descendants_of(proc.pid, include_identity=True)
            if mode == "sigterm":
                os.kill(proc.pid, signal.SIGTERM)
            elif mode == "sigkill":
                os.kill(proc.pid, signal.SIGKILL)
            else:
                stop_drain.set()
                drainer.join(timeout=2)
                os.close(master)
                master_open = False

            deadline = time.monotonic() + 8.0
            while time.monotonic() < deadline and proc.poll() is None:
                time.sleep(0.05)
            rc = proc.poll()
            assert rc is not None, f"pre-ready wait_sock={wait_sock} {mode} failed to exit"
            if mode == "sigterm":
                assert rc in (-signal.SIGTERM, 143), rc
            elif mode == "sigkill":
                assert rc == -signal.SIGKILL, rc
            else:
                assert rc in (0, 129, -signal.SIGHUP), rc

            settle = time.monotonic() + 2.0
            while time.monotonic() < settle:
                if is_gone(proc.pid) and not collect_survivors(proc.pid, tracked) and not pgid_alive(proc.pid):
                    break
                time.sleep(0.05)
            assert is_gone(proc.pid)
            assert not collect_survivors(proc.pid, tracked)
            assert not pgid_alive(proc.pid)

            if sock.exists() or sock.is_symlink():
                verify_leftover_socket(project, env, sock)
        finally:
            stop_drain.set()
            drainer.join(timeout=2)
            if master_open:
                os.close(master)
            cleanup_process_tree(proc, tracked)


def verify_sigint_interruption(root: Path, project: Path, env: dict, sock: Path, master: int) -> None:
    specs = (
        ("turn", "query_active", {"event": "snapshot", "query_active": False, "loading": False, "generation": 0}),
        ("queue", "invalid queue snapshot", {"event": "snapshot", "messages": []}),
        ("subagents", "invalid subagent count snapshot", {"event": "snapshot", "running": 0}),
    )
    children: list[subprocess.Popen] = []
    try:
        for kind, _, snap in specs:
            sigint_trace = root / f"sigint-{kind}.trace"
            sigint_trace.write_text("", encoding="utf-8")
            obs = subprocess.Popen(
                [*harnctl_with_trace(sigint_trace), "runtime", "observe", kind, "--socket", str(sock)],
                cwd=project,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            children.append(obs)
            ev = next_ndjson(obs)["result"]
            for k, v in snap.items():
                assert ev[k] == v, (kind, k, ev, snap)
            assert probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": kind, "action": "read"})["active"] == 1
            obs.send_signal(signal.SIGINT)
            assert obs.wait(timeout=3) == -signal.SIGINT
            assert sigint_trace.read_text(encoding="utf-8") == "", f"unexpected trace on SIGINT for {kind}"

        deadline = time.monotonic() + 5.0
        while time.monotonic() < deadline:
            stats = probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": "all", "action": "read"})
            if all(stats[k]["active"] == 0 for k, _, _ in specs):
                break
            time.sleep(0.3)
        stats = probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": "all", "action": "read"})
        for kind, _, _ in specs:
            assert stats[kind]["active"] == 0 and stats[kind]["subscribes"] == stats[kind]["unsubscribes"], (kind, stats[kind])

        for subcmd, key_bytes in (("backspace", b"\x7f"), ("enter", b"\r")):
            invoke_json(project, env, "runtime", "draft", "edit", "--socket", str(sock), "--text", "holdme")
            hold_trace = root / f"sigint-hold-{subcmd}.trace"
            hold_trace.write_text("", encoding="utf-8")
            hold = subprocess.Popen(
                [
                    *harnctl_with_trace(hold_trace),
                    "runtime",
                    "intercept",
                    subcmd,
                    "--socket",
                    str(sock),
                    "--expect",
                    "holdme",
                    "--timeout-ms",
                    "8000",
                ],
                cwd=project,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            children.append(hold)
            assert next_ndjson(hold)["result"] == {"event": "armed"}
            dup = invoke(
                project,
                env,
                "runtime",
                "intercept",
                subcmd,
                "--socket",
                str(sock),
                "--expect",
                "holdme",
                "--timeout-ms",
                "200",
                check=False,
            )
            assert dup.returncode != 0
            hold.send_signal(signal.SIGINT)
            assert hold.wait(timeout=3) == -signal.SIGINT
            assert hold_trace.read_text(encoding="utf-8") == ""

            deadline = time.monotonic() + 3.5
            while time.monotonic() < deadline:
                rearm = invoke(
                    project,
                    env,
                    "runtime",
                    "intercept",
                    subcmd,
                    "--socket",
                    str(sock),
                    "--expect",
                    "holdme",
                    "--timeout-ms",
                    "80",
                    check=False,
                )
                if rearm.returncode == 0:
                    assert [json.loads(l)["result"]["event"] for l in rearm.stdout.splitlines()] == ["armed", "expired"]
                    break
                time.sleep(0.1)
            else:
                raise AssertionError(f"hold {subcmd} guard did not expire after SIGINT")

            os.write(master, key_bytes)
            expected = "holdm" if subcmd == "backspace" else ""
            deadline = time.monotonic() + 5.0
            while time.monotonic() < deadline:
                if invoke_json(project, env, "runtime", "inspect", "draft", "--socket", str(sock))["text"] == expected:
                    break
                time.sleep(0.05)
            assert invoke_json(project, env, "runtime", "inspect", "draft", "--socket", str(sock))["text"] == expected
            if subcmd == "backspace":
                invoke_json(project, env, "runtime", "draft", "edit", "--socket", str(sock), "--expect", "holdm", "--text", "")
            else:
                deadline = time.monotonic() + 5.0
                while time.monotonic() < deadline:
                    st = invoke_json(project, env, "runtime", "inspect", "turn.status", "--socket", str(sock))
                    if not st["query_active"] and not st["loading"]:
                        break
                    time.sleep(0.05)
    finally:
        terminate_owned_children(children)


def run_check() -> None:
    def _on_alarm(signum, frame):
        raise TimeoutError(f"cc_runtime_inspector_lifetime exceeded {SCRIPT_DEADLINE_S}s deadline")

    signal.signal(signal.SIGALRM, _on_alarm)
    signal.alarm(SCRIPT_DEADLINE_S)
    try:
        with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-cu-") as tmp, LoopbackMessagesServer() as srv:
            os.chmod(tmp, 0o700)
            root = Path(tmp).resolve()
            project = root / "project"
            home = root / "home"
            config = root / "config"
            tmp_dir = root / "tmp"
            for d in (project, home, config, tmp_dir):
                d.mkdir(mode=0o700)

            (config / ".claude.json").write_text(
                json.dumps(
                    {
                        "hasCompletedOnboarding": True,
                        "theme": "dark",
                        "lastOnboardingVersion": REVISION,
                        "projects": {str(project): {"hasTrustDialogAccepted": True}},
                    }
                ),
                encoding="utf-8",
            )
            trace_file = TRACE_ARG or (root / "trace.jsonl")
            if not trace_file.exists():
                trace_file.touch(mode=0o600)

            env = {
                "PATH": os.environ["PATH"],
                "HOME": str(home),
                "XDG_CONFIG_HOME": str(home),
                "XDG_CACHE_HOME": str(home),
                "TMPDIR": str(tmp_dir),
                "CLAUDE_CONFIG_DIR": str(config),
                "ANTHROPIC_AUTH_TOKEN": "local-test",
                "ANTHROPIC_BASE_URL": srv.base_url,
                "DISABLE_AUTOUPDATER": "1",
                "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
                "TERM": "xterm-256color",
            }

            verify_socket_ownership_and_prelaunch(root, project, env, srv)
            verify_pre_ready_startup_loss(root, project, env)

            sock_a = root / "a.sock"
            children: list[subprocess.Popen] = []
            with managed_tui(project, env, sock=sock_a) as (proc_a, master_a, _, _):
                st_a = sock_a.lstat()
                assert stat.S_ISSOCK(st_a.st_mode) and st_a.st_uid == os.geteuid()

                # Symlink to live socket must fail closed on both launch and connect.
                sym_sock = root / "sym.sock"
                sym_sock.symlink_to(sock_a)
                assert invoke(project, env, "cli", "launch", "--inspect-socket", str(sym_sock), check=False).returncode != 0
                assert invoke(project, env, "runtime", "inspect", "draft", "--socket", str(sym_sock), check=False).returncode != 0
                assert sym_sock.is_symlink() and sym_sock.resolve() == sock_a

                sock_c = root / "c.sock"
                with (
                    managed_tui(project, env, sock=None) as (proc_b, master_b, _, _),
                    managed_tui(project, env, sock=sock_c) as (proc_c, master_c, _, _),
                ):
                    disc_none = invoke_json(project, env, "registry", "session", "discover", "--project", str(project))
                    assert all(
                        s["attachment"]["available"] is False
                        and s["attachment"]["reason"] == "inspector_not_activated_or_unspecified"
                        for s in disc_none["sessions"]
                    ), disc_none

                    disc = invoke_json(project, env, "registry", "session", "discover", "--project", str(project), "--socket", str(sock_a))
                    by_pid = {s["pid"]: s for s in disc["sessions"]}
                    assert {proc_a.pid, proc_b.pid, proc_c.pid}.issubset(by_pid), by_pid
                    row_a = by_pid[proc_a.pid]
                    row_b = by_pid[proc_b.pid]
                    row_c = by_pid[proc_c.pid]
                    assert row_a["attachment"] == {
                        "available": True,
                        "kind": "inspector",
                        "reason": None,
                        "socket": str(sock_a),
                    }, row_a
                    for sib_row in (row_b, row_c):
                        assert sib_row["attachment"] == {
                            "available": False,
                            "kind": "inspector",
                            "reason": "socket_belongs_to_other_instance",
                            "socket": None,
                        }, sib_row
                    assert len({row_a["session_id"], row_b["session_id"], row_c["session_id"]}) == 3
                    info_a0 = ps_info(proc_a.pid, include_identity=True)
                    info_b0 = ps_info(proc_b.pid, include_identity=True)
                    info_c0 = ps_info(proc_c.pid, include_identity=True)

                    # Cross-instance socket access must fail closed in both directions.
                    for bad_sock, bad_id in ((sock_a, row_b["id"]), (sock_a, row_c["id"]), (sock_c, row_a["id"])):
                        assert (
                            invoke(
                                project,
                                env,
                                "runtime",
                                "inspect",
                                "draft",
                                "--socket",
                                str(bad_sock),
                                "--instance",
                                bad_id,
                                check=False,
                            ).returncode
                            != 0
                        )
                    b_live = invoke_json(project, env, "bindings", "--socket", str(sock_a), "--instance", row_a["id"])
                    assert b_live["interfaces"]["runtime"]["turn.observe"]["available"] is True

                    # Install in-process subscription wrappers on Target A.
                    for kind, marker in (
                        ("turn", "query_active"),
                        ("queue", "invalid queue snapshot"),
                        ("subagents", "invalid subagent count snapshot"),
                    ):
                        assert probe_renderer(sock_a, WRAP_SUBSCRIBE, {"kind": kind, "action": "install", "marker": marker}) == {
                            "subscribes": 0,
                            "unsubscribes": 0,
                            "active": 0,
                        }

                    try:
                        # 1. Observer/hold SIGINT interruption (trace impossible -> independent evidence).
                        verify_sigint_interruption(root, project, env, sock_a, master_a)

                        # 2. Loss of controller & observer mid-turn -> reattachment -> surviving target recovery.
                        doomed_turn_trace = root / "midturn-kill.trace"
                        doomed_turn_trace.write_text("", encoding="utf-8")
                        doomed_obs = subprocess.Popen(
                            [*harnctl_with_trace(doomed_turn_trace), "runtime", "observe", "turn", "--socket", str(sock_a)],
                            cwd=project,
                            env=env,
                            stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE,
                            text=True,
                        )
                        surv_q_trace = len(read_trace_lines(trace_file))
                        surv_queue = subprocess.Popen(
                            [*harnctl_with_trace(trace_file), "runtime", "observe", "queue", "--socket", str(sock_a)],
                            cwd=project,
                            env=env,
                            stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE,
                            text=True,
                        )
                        surv_sub = subprocess.Popen(
                            [*harnctl_with_trace(trace_file), "runtime", "observe", "subagents", "--socket", str(sock_a)],
                            cwd=project,
                            env=env,
                            stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE,
                            text=True,
                        )
                        children.extend([doomed_obs, surv_queue, surv_sub])
                        assert next_ndjson(doomed_obs)["result"]["query_active"] is False
                        assert next_ndjson(surv_queue)["result"] == {"event": "snapshot", "messages": []}
                        assert next_ndjson(surv_sub)["result"] == {"event": "snapshot", "running": 0}

                        raw_ctrl = InspectorProbe(sock_a)
                        assert raw_ctrl.call("Runtime.evaluate", {"expression": "process.pid", "returnByValue": True})["result"]["value"] == proc_a.pid

                        invoke_json(project, env, "runtime", "send", "--socket", str(sock_a), "--text", "lifetime-hold-turn")
                        assert srv.turn_entered.wait(timeout=8.0)
                        for _ in range(8):
                            ev_d = next_ndjson(doomed_obs)["result"]
                            if ev_d["query_active"] is True:
                                break
                        else:
                            raise AssertionError(f"doomed_obs did not reach query_active=True: {ev_d}")

                        # Abruptly lose both the mid-turn observer (SIGKILL) and raw CDP controller (raw TCP close).
                        doomed_obs.kill()
                        assert doomed_obs.wait(timeout=3) == -signal.SIGKILL
                        assert doomed_turn_trace.read_text(encoding="utf-8") == ""
                        raw_ctrl.sock.close()

                        deadline = time.monotonic() + 5.0
                        while time.monotonic() < deadline:
                            mid_stats = probe_renderer(sock_a, WRAP_SUBSCRIBE, {"kind": "all", "action": "read"})
                            if mid_stats["turn"]["active"] == 0:
                                break
                            time.sleep(0.3)
                        mid_stats = probe_renderer(sock_a, WRAP_SUBSCRIBE, {"kind": "all", "action": "read"})
                        assert mid_stats["turn"]["active"] == 0 and mid_stats["queue"]["active"] == 1 and mid_stats["subagents"]["active"] == 1, mid_stats

                        # Reattach new client & observer while turn is still active; verify same process & session identity.
                        disc_mid = invoke_json(project, env, "registry", "session", "discover", "--project", str(project), "--socket", str(sock_a))
                        row_a_mid = next(s for s in disc_mid["sessions"] if s["pid"] == proc_a.pid)
                        assert row_a_mid["id"] == row_a["id"] and row_a_mid["session_id"] == row_a["session_id"]
                        assert ps_info(proc_a.pid, include_identity=True)["lstart"] == info_a0["lstart"]

                        reattached_obs = subprocess.Popen(
                            [*harnctl_with_trace(trace_file), "runtime", "observe", "turn", "--socket", str(sock_a)],
                            cwd=project,
                            env=env,
                            stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE,
                            text=True,
                        )
                        children.append(reattached_obs)
                        snap_mid = next_ndjson(reattached_obs)
                        assert snap_mid["result"]["event"] == "snapshot" and snap_mid["result"]["query_active"] is True, snap_mid

                        invoke_json(project, env, "runtime", "queue", "submit", "--socket", str(sock_a), "--text", "queued-during-reattach")
                        q_reattach = next_ndjson(surv_queue)["result"]
                        assert q_reattach["event"] == "change" and len(q_reattach["messages"]) == 1, q_reattach
                        assert q_reattach["messages"][0]["text"] == "queued-during-reattach" and q_reattach["messages"][0]["wait"] is True, q_reattach

                        srv.turn_release.set()
                        q_drained = False
                        for _ in range(4):
                            q_ev = next_ndjson(surv_queue, timeout=8.0)["result"]
                            assert q_ev["event"] == "change", q_ev
                            if q_ev == {"event": "change", "messages": []}:
                                q_drained = True
                                break
                            assert len(q_ev["messages"]) == 1 and q_ev["messages"][0]["text"] == "queued-during-reattach", q_ev
                        assert q_drained, "surv_queue did not report drained []"
                        t_reattach = None
                        for _ in range(8):
                            ev = next_ndjson(reattached_obs, timeout=8.0)["result"]
                            assert ev["event"] == "change", ev
                            if ev["query_active"] is False and ev["loading"] is False:
                                t_reattach = ev
                                break
                        assert t_reattach is not None, "reattached turn.observe did not report idle"
                        surv_queue.stdout.close()
                        assert surv_queue.wait(timeout=4) == 0, surv_queue.stderr.read()
                        reattached_obs.stdout.close()
                        assert reattached_obs.wait(timeout=4) == 0, reattached_obs.stderr.read()
                        surv_sub.stdout.close()
                        assert surv_sub.wait(timeout=4) == 0, surv_sub.stderr.read()
                        # All 3 observers emitted streamed receipts on trace_file.
                        recent = [json.loads(l)["binding"] for l in read_trace_lines(trace_file)[surv_q_trace:]]
                        assert sorted(recent) == ["queue.observe", "subagents.observe", "turn.observe"], recent

                        # Surviving target returns to ordinary PTY turn behavior.
                        req_n = srv.snapshot_len()
                        os.write(master_a, b"ordinary-after-loss\r")
                        deadline = time.monotonic() + 8.0
                        while time.monotonic() < deadline:
                            if any("ordinary-after-loss" in json.dumps(r.get("messages", [])) for r in srv.since(req_n)):
                                st = invoke_json(project, env, "runtime", "inspect", "turn.status", "--socket", str(sock_a))
                                if not st["query_active"] and not st["loading"]:
                                    break
                            time.sleep(0.05)
                        assert any("ordinary-after-loss" in json.dumps(r.get("messages", [])) for r in srv.since(req_n))

                        # Sibling B (ordinary uninstrumented launch in same project) remains unaffected & interactive.
                        req_b = srv.snapshot_len()
                        os.write(master_b, b"sibling-still-healthy\r")
                        deadline = time.monotonic() + 8.0
                        while time.monotonic() < deadline:
                            if any("sibling-still-healthy" in json.dumps(r.get("messages", [])) for r in srv.since(req_b)):
                                break
                            time.sleep(0.05)
                        assert any("sibling-still-healthy" in json.dumps(r.get("messages", [])) for r in srv.since(req_b))
                        assert ps_info(proc_b.pid, include_identity=True)["lstart"] == info_b0["lstart"]
                        assert invoke_json(project, env, "runtime", "inspect", "draft", "--socket", str(sock_c), "--instance", row_c["id"])["text"] == ""
                        assert ps_info(proc_c.pid, include_identity=True)["lstart"] == info_c0["lstart"]
                    finally:
                        terminate_owned_children(children)
                        children.clear()
                        if proc_a.poll() is None:
                            try:
                                probe_renderer(sock_a, WRAP_SUBSCRIBE, {"kind": "all", "action": "restore"})
                            except (OSError, RuntimeError):
                                pass

                    # 3. Clean target /exit while observer & hold are attached, sibling B survives.
                    obs_exit_trace = root / "target-exit-obs.trace"
                    hold_exit_trace = root / "target-exit-hold.trace"
                    obs_exit_trace.write_text("", encoding="utf-8")
                    hold_exit_trace.write_text("", encoding="utf-8")
                    obs_exit = subprocess.Popen(
                        [*harnctl_with_trace(obs_exit_trace), "runtime", "observe", "turn", "--socket", str(sock_a)],
                        cwd=project,
                        env=env,
                        stdin=subprocess.DEVNULL,
                        stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE,
                        text=True,
                    )
                    hold_exit = subprocess.Popen(
                        [*harnctl_with_trace(hold_exit_trace), "runtime", "intercept", "enter", "--socket", str(sock_a), "--expect", "", "--timeout-ms", "8000"],
                        cwd=project,
                        env=env,
                        stdin=subprocess.DEVNULL,
                        stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE,
                        text=True,
                    )
                    children.extend([obs_exit, hold_exit])
                    assert next_ndjson(obs_exit)["result"]["query_active"] is False
                    assert next_ndjson(hold_exit)["result"] == {"event": "armed"}

                    os.write(master_a, b"/exit\r")
                    assert proc_a.wait(timeout=8) == 0
                    assert obs_exit.wait(timeout=5) != 0
                    obs_rec = json.loads(obs_exit_trace.read_text(encoding="utf-8").strip())
                    assert obs_rec["binding"] == "turn.observe" and obs_rec["outcome"] == "unknown", obs_rec
                    hold_rc = hold_exit.wait(timeout=5)
                    hold_rec = json.loads(hold_exit_trace.read_text(encoding="utf-8").strip())
                    assert hold_rec["binding"] == "prompt.hold" and hold_rec["outcome"] in ("streamed", "unknown"), (hold_rc, hold_rec)
                    terminate_owned_children(children)
                    children.clear()

                    verify_leftover_socket(project, env, sock_a)

                    # Siblings B and C survive Target A's exit, then exit cleanly on /exit.
                    disc_after_a = invoke_json(project, env, "registry", "session", "discover", "--project", str(project), "--socket", str(sock_c))
                    assert {s["pid"] for s in disc_after_a["sessions"]} == {proc_b.pid, proc_c.pid}, disc_after_a
                    assert invoke_json(project, env, "runtime", "inspect", "draft", "--socket", str(sock_c), "--instance", row_c["id"])["text"] == ""
                    os.write(master_b, b"/exit\r")
                    os.write(master_c, b"/exit\r")
                    assert proc_b.wait(timeout=8) == 0
                    assert proc_c.wait(timeout=8) == 0

            # 4. Target SIGTERM, SIGKILL, and PTY disconnect -> observer failure receipts & leftover socket non-reuse.
            for mode in ("sigterm", "sigkill", "disconnect"):
                sock_m = root / f"target-{mode}.sock"
                with managed_tui(project, env, sock=sock_m) as (proc_m, master_m, _, close_master_m):
                    obs_m_trace = root / f"obs-{mode}.trace"
                    obs_m_trace.write_text("", encoding="utf-8")
                    obs_m = subprocess.Popen(
                        [*harnctl_with_trace(obs_m_trace), "runtime", "observe", "turn", "--socket", str(sock_m)],
                        cwd=project,
                        env=env,
                        stdin=subprocess.DEVNULL,
                        stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE,
                        text=True,
                    )
                    children.append(obs_m)
                    assert next_ndjson(obs_m)["result"]["query_active"] is False

                    hold_m = None
                    hold_m_trace = root / f"hold-{mode}.trace"
                    if mode == "sigkill":
                        hold_m_trace.write_text("", encoding="utf-8")
                        hold_m = subprocess.Popen(
                            [*harnctl_with_trace(hold_m_trace), "runtime", "intercept", "backspace", "--socket", str(sock_m), "--expect", "", "--timeout-ms", "8000"],
                            cwd=project,
                            env=env,
                            stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE,
                            text=True,
                        )
                        children.append(hold_m)
                        assert next_ndjson(hold_m)["result"] == {"event": "armed"}

                    if mode == "sigterm":
                        os.kill(proc_m.pid, signal.SIGTERM)
                        assert proc_m.wait(timeout=8) in (-signal.SIGTERM, 143)
                    elif mode == "sigkill":
                        os.kill(proc_m.pid, signal.SIGKILL)
                        assert proc_m.wait(timeout=8) == -signal.SIGKILL
                    else:
                        close_master_m()
                        assert proc_m.wait(timeout=8) in (0, 129, -signal.SIGHUP)

                    assert obs_m.wait(timeout=5) != 0
                    obs_m_rec = json.loads(obs_m_trace.read_text(encoding="utf-8").strip())
                    assert obs_m_rec["binding"] == "turn.observe" and obs_m_rec["outcome"] == "unknown", obs_m_rec
                    if hold_m is not None:
                        assert hold_m.wait(timeout=5) != 0
                        hold_m_rec = json.loads(hold_m_trace.read_text(encoding="utf-8").strip())
                        assert hold_m_rec["binding"] == "prompt.hold.backspace" and hold_m_rec["outcome"] == "unknown", hold_m_rec
                    terminate_owned_children(children)
                    children.clear()

                verify_leftover_socket(project, env, sock_m)

            # 5. Registry has no live sessions left; subsequent ordinary & fresh instrumented launches succeed cleanly.
            disc_empty = invoke_json(project, env, "registry", "session", "discover", "--project", str(project))
            assert disc_empty["sessions"] == [], disc_empty

            with managed_tui(project, env, sock=None) as (proc_ord, master_ord, _, _):
                req_ord = srv.snapshot_len()
                os.write(master_ord, b"subsequent-ordinary-launch\r")
                deadline = time.monotonic() + 8.0
                while time.monotonic() < deadline:
                    if any("subsequent-ordinary-launch" in json.dumps(r.get("messages", [])) for r in srv.since(req_ord)):
                        break
                    time.sleep(0.05)
                assert any("subsequent-ordinary-launch" in json.dumps(r.get("messages", [])) for r in srv.since(req_ord))
                os.write(master_ord, b"/exit\r")
                assert proc_ord.wait(timeout=8) == 0

            fresh_sock = root / "fresh.sock"
            with managed_tui(project, env, sock=fresh_sock) as (proc_f, master_f, _, _):
                assert invoke_json(project, env, "runtime", "inspect", "draft", "--socket", str(fresh_sock))["text"] == ""
                assert invoke_json(project, env, "runtime", "inspect", "turn.active", "--socket", str(fresh_sock))["active"] is False
                for subcmd, extra in (
                    ("enter", ["--expect", "", "--timeout-ms", "80"]),
                    ("backspace", ["--expect", "", "--timeout-ms", "80"]),
                ):
                    prev_n = len(read_trace_lines(trace_file))
                    res = invoke(
                        project,
                        env,
                        "runtime",
                        "intercept",
                        subcmd,
                        "--socket",
                        str(fresh_sock),
                        *extra,
                        cmd_prefix=harnctl_with_trace(trace_file),
                    )
                    assert [json.loads(l)["result"]["event"] for l in res.stdout.splitlines()] == ["armed", "expired"]
                    binding = "prompt.hold" if subcmd == "enter" else "prompt.hold.backspace"
                    assert_new_receipt(trace_file, prev_n, binding, "streamed")
                os.write(master_f, b"/exit\r")
                assert proc_f.wait(timeout=8) == 0
    finally:
        signal.alarm(0)


if __name__ == "__main__":
    run_check()
