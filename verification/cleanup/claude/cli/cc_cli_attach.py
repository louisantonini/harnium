"""Cleanup check for cli/attach using a scoped disposable foreground daemon and PTY."""

MEMBERS = ["attach"]

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import sys
import tempfile
import threading
import time

sys.dont_write_bytecode = True

from verification.fixtures.claude.bg_daemon_fixture import (
    DisposableBgDaemon,
    assert_no_trace_credit,
    drain_pty_step,
    expected_daemon_sock_dir,
    ps_identity,
    seed_isolated_config,
    snapshot_cc_daemon_siblings,
    start_pty_ctty,
    verify_cc_daemon_siblings_untouched,
    wait_bg_agent,
    wait_logs_contain,
    wait_pty_exit,
    wait_pty_output,
)
from verification.fixtures.filesystem_fixture import snapshot
from verification.fixtures.claude.native_write_fixture import (
    assert_no_owned_survivors,
    build_env,
    install_deadline,
    make_layout,
    run_bounded,
    terminate_owned_proc,
)

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE_FILE = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None


class _AttachLoopback:
    def __init__(self) -> None:
        self.lock = threading.Lock()
        self.messages_reqs: list[dict] = []
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def do_CONNECT(self):
                self.send_response(500)
                self.end_headers()

            def do_GET(self):
                self.send_response(500)
                self.end_headers()

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length)
                path = self.path.split("?")[0]
                if path == "/v1/messages/count_tokens":
                    payload = b'{"input_tokens":12}'
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(payload)))
                    self.end_headers()
                    self.wfile.write(payload)
                    return
                if path != "/v1/messages":
                    self.send_response(500)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return

                body = json.loads(raw)
                with outer.lock:
                    outer.messages_reqs.append(body)
                    req_num = len(outer.messages_reqs)

                conv = json.dumps(body.get("messages", []))
                reply = "bg-attached-turn-ok" if "attached-turn-lily" in conv else "bg-attach-seed-ok"
                try:
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Cache-Control", "no-cache")
                    self.send_header("Connection", "close")
                    self.end_headers()

                    def emit(kind: str, **fields):
                        data = json.dumps({"type": kind, **fields})
                        self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode("utf-8"))
                        self.wfile.flush()

                    emit(
                        "message_start",
                        message={
                            "id": f"msg_attach_{req_num}",
                            "type": "message",
                            "role": "assistant",
                            "model": body.get("model", "claude-test"),
                            "content": [],
                            "usage": {"input_tokens": 8, "output_tokens": 0},
                        },
                    )
                    emit("content_block_start", index=0, content_block={"type": "text", "text": ""})
                    emit("content_block_delta", index=0, delta={"type": "text_delta", "text": reply})
                    emit("content_block_stop", index=0)
                    emit(
                        "message_delta",
                        delta={"stop_reason": "end_turn", "stop_sequence": None},
                        usage={"output_tokens": 1},
                    )
                    emit("message_stop")
                except (BrokenPipeError, ConnectionResetError, OSError):
                    pass

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self._server.server_address[1]
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self._server.shutdown()
        self._server.server_close()


def _attach_and_wait_ready(trace_file: Path, bg_id: str, project: Path, env: dict[str, str], expected_bytes: bytes) -> tuple:
    proc, master = start_pty_ctty(
        [str(BINARY), "claude", f"--trace={trace_file}", "cli", "attach", bg_id],
        project,
        env,
    )
    buf = bytearray()
    try:
        assert wait_pty_output(master, buf, b"for agents", timeout=15.0), f"attach UI not ready: {buf[-400:]!r}"
        assert wait_pty_output(master, buf, expected_bytes, timeout=10.0), (
            f"expected {expected_bytes!r} in attach PTY: {buf[-600:]!r}"
        )
        for _ in range(4):
            drain_pty_step(master, buf)
        return proc, master, buf
    except BaseException:
        terminate_owned_proc(proc)
        os.close(master)
        raise


def main() -> None:
    install_deadline(150)
    with tempfile.TemporaryDirectory(prefix="harnctl-cu-attach-") as trace_tmp:
        trace_file = TRACE_FILE if TRACE_FILE is not None else Path(trace_tmp) / "trace.jsonl"
        if not trace_file.exists():
            trace_file.touch(mode=0o600)
        neg_trace = Path(trace_tmp) / "neg_trace.jsonl"
        neg_trace.touch(mode=0o600)

        with _AttachLoopback() as srv:
            # 1. Empty-store rejected invocations: no daemon spawned, no writes, no trace credit.
            with tempfile.TemporaryDirectory(prefix="harnctl-cu-attach-empty-") as empty_tmp:
                eroot = Path(empty_tmp).resolve()
                ehome, ecfg, eproj, etmp = make_layout(eroot)
                eenv = build_env(ehome, ecfg, etmp, srv.port)
                eenv["TERM"] = "xterm-256color"
                esock = expected_daemon_sock_dir(ecfg)
                esiblings = snapshot_cc_daemon_siblings(esock.name)
                before_empty = snapshot(eroot)
                for bad in (
                    ["cli", "attach", "missing-id"],
                    ["cli", "attach", ""],
                    ["cli", "attach", "-bad"],
                    ["cli", "attach", "missing-id", "extra"],
                ):
                    res = run_bounded([str(BINARY), "claude", f"--trace={neg_trace}", *bad], cwd=eproj, env=eenv, timeout=10.0)
                    assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout, res.stderr)
                    assert snapshot(eroot) == before_empty, f"rejected {bad} wrote files"
                    assert not esock.exists(), f"rejected {bad} created {esock}"
                verify_cc_daemon_siblings_untouched(esiblings, esock.name)
                assert_no_trace_credit(neg_trace)

            # 2. Live disposable foreground daemon, target + sibling background sessions.
            with tempfile.TemporaryDirectory(prefix="harnctl-cu-attach-live-") as work_tmp:
                root = Path(work_tmp).resolve()
                home, config, project, tmpdir = make_layout(root)
                env = build_env(home, config, tmpdir, srv.port)
                env["TERM"] = "xterm-256color"
                rev_res = run_bounded([str(BINARY), "claude", "bindings"], cwd=project, env=env, timeout=10.0)
                assert rev_res.returncode == 0, rev_res.stderr
                revision = json.loads(rev_res.stdout)["result"]["installed_version"]
                seed_isolated_config(config, project, revision)

                with DisposableBgDaemon(config, project, env) as daemon:
                    bg1 = run_bounded(
                        ["claude", "--bg", "--name", "orchid", "bg-attach-seed-prompt"],
                        cwd=project,
                        env=env,
                        timeout=15.0,
                    )
                    assert bg1.returncode == 0, (bg1.stdout, bg1.stderr)
                    orchid = wait_bg_agent(project, env, "orchid", daemon=daemon)

                    bg2 = run_bounded(
                        ["claude", "--bg", "--name", "cedar"],
                        cwd=project,
                        env=env,
                        timeout=15.0,
                    )
                    assert bg2.returncode == 0, (bg2.stdout, bg2.stderr)
                    cedar = wait_bg_agent(project, env, "cedar", daemon=daemon)

                    orchid_id = orchid["id"]
                    cedar_id = cedar["id"]
                    orchid_ident = ps_identity(int(orchid["pid"]))
                    cedar_ident = ps_identity(int(cedar["pid"]))
                    assert orchid_ident is not None and cedar_ident is not None

                    wait_logs_contain(project, env, orchid_id, "bg-attach-seed-ok")

                    # 2a. Rejected attach arguments on populated daemon (no trace credit, siblings intact).
                    proj_before_neg = snapshot(project)
                    for bad in (
                        ["cli", "attach", orchid_id[:4]],
                        ["cli", "attach", "orchid"],
                        ["cli", "attach", "missing-bg-id"],
                        ["cli", "attach", orchid_id, "extra"],
                        ["cli", "attach", f"interactive:{orchid['pid']}:{orchid['sessionId']}"],
                    ):
                        res = run_bounded(
                            [str(BINARY), "claude", f"--trace={neg_trace}", *bad],
                            cwd=project,
                            env=env,
                            timeout=10.0,
                        )
                        assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout, res.stderr)
                    assert snapshot(project) == proj_before_neg
                    assert_no_trace_credit(neg_trace)
                    assert ps_identity(int(orchid["pid"])) == orchid_ident
                    assert ps_identity(int(cedar["pid"])) == cedar_ident

                    # 2b. Actual attach, interactive turn inside attached PTY, and Ctrl+B d clean detach.
                    proj_before = snapshot(project)
                    proc, master, buf = _attach_and_wait_ready(trace_file, orchid_id, project, env, b"bg-attach-seed-ok")
                    try:
                        os.write(master, b"attached-turn-lily")
                        time.sleep(0.3)
                        os.write(master, b"\r")
                        assert wait_pty_output(master, buf, b"bg-attached-turn-ok", timeout=15.0), (
                            f"attached interactive turn reply missing from PTY: {buf[-600:]!r}"
                        )
                        time.sleep(0.2)
                        os.write(master, b"\x02")
                        time.sleep(0.15)
                        os.write(master, b"d")
                        rc = wait_pty_exit(proc, master, buf, timeout=8.0)
                        assert rc == 0, f"attach exited {rc} after Ctrl+B d"
                    finally:
                        terminate_owned_proc(proc)
                        os.close(master)

                    assert_no_owned_survivors([proc.pid])
                    assert ps_identity(int(orchid["pid"])) == orchid_ident
                    assert ps_identity(int(cedar["pid"])) == cedar_ident
                    assert snapshot(project) == proj_before
                    wait_logs_contain(project, env, orchid_id, "bg-attached-turn-ok")

                    # 2c. Second attach + Ctrl+Z detach.
                    proc2, master2, buf2 = _attach_and_wait_ready(
                        trace_file, orchid_id, project, env, b"bg-attached-turn-ok"
                    )
                    try:
                        time.sleep(0.2)
                        os.write(master2, b"\x1a")
                        rc2 = wait_pty_exit(proc2, master2, buf2, timeout=8.0)
                        assert rc2 == 0, f"attach exited {rc2} after Ctrl+Z"
                    finally:
                        terminate_owned_proc(proc2)
                        os.close(master2)

                    assert_no_owned_survivors([proc2.pid])
                    assert ps_identity(int(orchid["pid"])) == orchid_ident
                    assert ps_identity(int(cedar["pid"])) == cedar_ident

                    # 2d. Abnormal termination (SIGTERM to attach PTY) leaves attach dead and both sessions intact.
                    proc3, master3, _ = _attach_and_wait_ready(
                        trace_file, orchid_id, project, env, b"bg-attached-turn-ok"
                    )
                    try:
                        proc3.terminate()
                        proc3.wait(timeout=5.0)
                    finally:
                        terminate_owned_proc(proc3)
                        os.close(master3)

                    assert_no_owned_survivors([proc3.pid])
                    assert ps_identity(int(orchid["pid"])) == orchid_ident
                    assert ps_identity(int(cedar["pid"])) == cedar_ident
                    assert snapshot(project) == proj_before

                    # 2e. Stop orchid via native claude stop, then wake it via harnctl cli attach (include_stopped=True).
                    stop_nat = run_bounded(["claude", "stop", orchid_id], cwd=project, env=env, timeout=15.0)
                    assert stop_nat.returncode == 0, stop_nat.stderr
                    wait_bg_agent(project, env, "orchid", state="stopped", daemon=daemon)
                    assert_no_owned_survivors([int(orchid["pid"])])

                    proc4, master4, buf4 = _attach_and_wait_ready(
                        trace_file, orchid_id, project, env, b"bg-attached-turn-ok"
                    )
                    try:
                        time.sleep(0.2)
                        os.write(master4, b"\x02")
                        time.sleep(0.15)
                        os.write(master4, b"d")
                        rc4 = wait_pty_exit(proc4, master4, buf4, timeout=8.0)
                        assert rc4 == 0, f"woken attach exited {rc4}"
                    finally:
                        terminate_owned_proc(proc4)
                        os.close(master4)

                    assert_no_owned_survivors([proc4.pid])
                    woken = wait_bg_agent(project, env, "orchid", daemon=daemon)
                    assert woken["state"] != "stopped", woken
                    assert ps_identity(int(woken["pid"])) is not None
                    assert ps_identity(int(cedar["pid"])) == cedar_ident
                    assert snapshot(project) == proj_before

        # 3. Verify positive trace receipt.
        receipts = [json.loads(line) for line in trace_file.read_text(encoding="utf-8").splitlines() if line.strip()]
        assert any(
            r.get("harness") == "claude"
            and r.get("namespace") == "cli"
            and r.get("binding") == "attach"
            and r.get("implementation") == "cli"
            and r.get("outcome") == "handoff_requested"
            for r in receipts
        ), receipts
        assert_no_trace_credit(neg_trace)


if __name__ == "__main__":
    main()
