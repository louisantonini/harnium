"""Approval pending, command, and file-change decisions leave no residue across peers or daemon restarts."""
MEMBERS = ["protocol.approval.command", "protocol.approval.file_change", "protocol.approval.pending"]

import base64
from contextlib import closing, contextmanager
import json
import os
from pathlib import Path
import socket
import struct
import subprocess
import sys
import time

from codex_fixture import (
    CodexFixture,
    ev_completed,
    ev_function_call,
    ev_response_created,
    text_response,
)

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE = [f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else []


def exec_command_events(call_id: str, cmd: str, workdir: str, response_id: str, *, escalated: bool = False):
    payload = {"cmd": cmd, "workdir": workdir, "yield_time_ms": 1000}
    if escalated:
        payload["sandbox_permissions"] = "require_escalated"
        payload["justification"] = "Cleanup probe harmless approval."
    return [
        ev_response_created(response_id),
        ev_function_call(call_id, "exec_command", json.dumps(payload)),
        ev_completed(response_id),
    ]


class LocalWs:
    """Minimal RFC6455 client over AF_UNIX that keeps RPC replies separate from server requests."""

    def __init__(self, sock_path: Path):
        self._sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._sock.settimeout(10.0)
        self._sock.connect(str(sock_path))
        key = base64.b64encode(os.urandom(16)).decode("ascii")
        req = (
            "GET / HTTP/1.1\r\n"
            "Host: localhost\r\n"
            "Upgrade: websocket\r\n"
            "Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\n"
            "Sec-WebSocket-Version: 13\r\n\r\n"
        )
        self._sock.sendall(req.encode("ascii"))
        resp = b""
        while b"\r\n\r\n" not in resp:
            chunk = self._sock.recv(4096)
            if not chunk:
                raise RuntimeError("EOF during WS handshake")
            resp += chunk
        if not resp.startswith(b"HTTP/1.1 101"):
            raise RuntimeError(f"WS handshake failed: {resp[:120]!r}")
        self._next_id = 1
        self._messages = []
        self.call("initialize", {"clientInfo": {"name": "codex-approval-cleanup", "version": "0.1.0"}})
        self.notify("initialized")

    def _recv_exact(self, n: int) -> bytes:
        buf = bytearray()
        while len(buf) < n:
            chunk = self._sock.recv(n - len(buf))
            if not chunk:
                raise RuntimeError("unexpected EOF on daemon socket")
            buf.extend(chunk)
        return bytes(buf)

    def _send(self, obj: dict):
        data = json.dumps(obj).encode("utf-8")
        mask = os.urandom(4)
        header = bytearray([0x81])
        length = len(data)
        if length < 126:
            header.append(0x80 | length)
        elif length < 65536:
            header.append(0x80 | 126)
            header.extend(struct.pack("!H", length))
        else:
            header.append(0x80 | 127)
            header.extend(struct.pack("!Q", length))
        header.extend(mask)
        masked = bytes(b ^ mask[i % 4] for i, b in enumerate(data))
        self._sock.sendall(bytes(header) + masked)

    def _recv(self) -> dict:
        while True:
            b0, b1 = self._recv_exact(2)
            opcode = b0 & 0x0F
            length = b1 & 0x7F
            if length == 126:
                length = struct.unpack("!H", self._recv_exact(2))[0]
            elif length == 127:
                length = struct.unpack("!Q", self._recv_exact(8))[0]
            payload = self._recv_exact(length)
            if opcode == 0x8:
                raise RuntimeError("daemon closed websocket")
            if opcode in (0x9, 0xA):
                continue
            if opcode == 0x1:
                return json.loads(payload.decode("utf-8"))

    def notify(self, method: str, params=None):
        msg = {"method": method}
        if params is not None:
            msg["params"] = params
        self._send(msg)

    def call(self, method: str, params=None) -> dict:
        req_id = self._next_id
        self._next_id += 1
        msg = {"id": req_id, "method": method}
        if params is not None:
            msg["params"] = params
        self._send(msg)
        while True:
            reply = self._recv()
            if reply.get("id") == req_id and "method" not in reply:
                if "error" in reply:
                    raise RuntimeError(f"RPC error on {method}: {reply['error']}")
                return reply["result"]
            self._messages.append(reply)

    def wait_for(self, predicate, timeout: float = 10.0) -> dict:
        deadline = time.monotonic() + timeout
        while True:
            for idx, msg in enumerate(self._messages):
                if predicate(msg):
                    return self._messages.pop(idx)
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError("timed out waiting for daemon message")
            self._sock.settimeout(min(remaining, 1.0))
            try:
                msg = self._recv()
            except socket.timeout:
                continue
            self._messages.append(msg)

    def close(self):
        self._sock.close()


_DAEMON_SEQ = 0


@contextmanager
def owned_daemon(fx: CodexFixture, *, force_exit: bool = False):
    global _DAEMON_SEQ
    _DAEMON_SEQ += 1
    sock = fx.root / f"d{_DAEMON_SEQ}.sock"
    err_log = fx.root / f"d{_DAEMON_SEQ}.stderr"
    with err_log.open("wb") as stderr_f:
        proc = subprocess.Popen(
            ["codex", "app-server", "--listen", f"unix://{sock}"],
            cwd=fx.project,
            env=fx.env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=stderr_f,
        )
        try:
            deadline = time.monotonic() + 10.0
            while not sock.is_socket():
                if proc.poll() is not None:
                    detail = err_log.read_text(encoding="utf-8", errors="replace")
                    raise RuntimeError(f"daemon exited early ({proc.returncode}): {detail}")
                if time.monotonic() >= deadline:
                    raise TimeoutError("daemon socket did not appear within 10s")
                time.sleep(0.05)
            yield sock
        finally:
            if proc.poll() is None:
                if force_exit:
                    proc.kill()
                else:
                    proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)


def run_harnctl(fx: CodexFixture, sock: Path, *args, with_trace: bool = True, expect_ok: bool = True):
    trace_flags = TRACE if with_trace else []
    res = fx.run_cmd(
        [str(BINARY), "codex", *trace_flags, "app-server", *args, "--socket", str(sock)],
        timeout=20,
    )
    if expect_ok:
        assert res.returncode == 0, (args, res.returncode, res.stderr, res.stdout)
        return json.loads(res.stdout)
    assert res.returncode != 0 and not res.stdout, (args, res.returncode, res.stderr, res.stdout)
    return res


def read_thread(ws: LocalWs, thread_id: str) -> dict:
    return ws.call("thread/read", {"threadId": thread_id, "includeTurns": False})["thread"]


def wait_flag(ws: LocalWs, thread_id: str, flag: str, *, present: bool = True, timeout: float = 10.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        status = read_thread(ws, thread_id)["status"]
        flags = status.get("activeFlags", [])
        if present and status.get("type") == "active" and flag in flags:
            return status
        if not present and flag not in flags:
            return status
        time.sleep(0.05)
    raise AssertionError(f"timed out waiting for {flag} present={present} on {thread_id}")


def wait_idle(ws: LocalWs, thread_id: str, timeout: float = 10.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if read_thread(ws, thread_id)["status"]["type"] == "idle":
            return
        time.sleep(0.05)
    raise AssertionError(f"timed out waiting for thread {thread_id} idle")


def run_plain_turn(fx: CodexFixture, ws: LocalWs, thread_id: str, prompt: str, expected_text: str = "local-ok"):
    fx.server.clear_requests()
    turn = ws.call(
        "turn/start",
        {"threadId": thread_id, "input": [{"type": "text", "text": prompt, "text_elements": []}]},
    )["turn"]["id"]
    done = ws.wait_for(
        lambda m: m.get("method") == "turn/completed" and (m.get("params") or {}).get("turn", {}).get("id") == turn
    )
    assert done["params"]["turn"]["status"] == "completed", done
    assert fx.server.requests, "expected local Responses request"
    assert any(prompt in req.input_texts(role="user") for req in fx.server.requests)


with CodexFixture() as fx:
    cfg = fx.codex_home / "config.toml"
    cfg_text = cfg.read_text(encoding="utf-8")
    assert 'approval_policy = "never"' in cfg_text
    cfg_text = cfg_text.replace(
        'approval_policy = "never"',
        'approval_policy = "on-request"\nsandbox_mode = "read-only"',
        1,
    )
    cfg_text += f'\n[projects.{json.dumps(str(fx.project))}]\ntrust_level = "trusted"\n'
    cfg.write_text(cfg_text, encoding="utf-8")
    original_cfg = cfg.read_bytes()

    patch_cmd = (
        "apply_patch <<'EOF'\n"
        "*** Begin Patch\n"
        "*** Add File: probe_declined.txt\n"
        "+hello\n"
        "*** End Patch\n"
        "EOF"
    )

    for forced in (False, True):
        with owned_daemon(fx, force_exit=forced) as sock:
            with closing(LocalWs(sock)) as ws:
                tid = ws.call(
                    "thread/start",
                    {
                        "cwd": str(fx.project),
                        "model": fx.model,
                        "approvalPolicy": "on-request",
                        "sandbox": "read-only",
                    },
                )["thread"]["id"]
                peer = ws.call(
                    "thread/start",
                    {
                        "cwd": str(fx.project),
                        "model": fx.model,
                        "approvalPolicy": "on-request",
                        "sandbox": "read-only",
                    },
                )["thread"]["id"]

                # Precondition guard: idle threads fail closed without --attach or waitingOnApproval.
                run_harnctl(fx, sock, "approval", "pending", "--thread", tid, with_trace=False, expect_ok=False)
                run_harnctl(fx, sock, "approval", "pending", "--thread", tid, "--attach", with_trace=False, expect_ok=False)

                # Turn 1: escalated command execution -> pending observe -> peer turn isolation -> once-only accept.
                fx.server.clear_requests()
                fx.server.queue_response(
                    exec_command_events("call_cmd_1", "/bin/sh -c 'echo HARMLESS_CMD_OK'", str(fx.project), "r_cmd_1", escalated=True)
                )
                fx.server.queue_text("cmd-accepted-ok")
                t1 = ws.call(
                    "turn/start",
                    {"threadId": tid, "input": [{"type": "text", "text": "run escalated cmd", "text_elements": []}]},
                )["turn"]["id"]
                sr1 = ws.wait_for(lambda m: m.get("method") == "item/commandExecution/requestApproval")
                assert sr1["params"]["threadId"] == tid
                wait_flag(ws, tid, "waitingOnApproval", present=True)

                # Peer thread on same daemon is NOT waitingOnApproval and completes a turn concurrently.
                assert "waitingOnApproval" not in read_thread(ws, peer)["status"].get("activeFlags", [])
                fx.server.queue_text("peer-concurrent-ok")
                peer_turn = ws.call(
                    "turn/start",
                    {"threadId": peer, "input": [{"type": "text", "text": "peer concurrent", "text_elements": []}]},
                )["turn"]["id"]
                peer_done = ws.wait_for(
                    lambda m: m.get("method") == "turn/completed"
                    and (m.get("params") or {}).get("turn", {}).get("id") == peer_turn
                )
                assert peer_done["params"]["turn"]["status"] == "completed"

                pend1 = run_harnctl(fx, sock, "approval", "pending", "--thread", tid, "--attach")
                assert pend1["meta"] == {
                    "harness": "codex",
                    "namespace": "app-server",
                    "binding": "protocol.approval.pending",
                    "implementation": "daemon",
                    "outcome": "observed",
                }
                reqs1 = pend1["result"]["requests"]
                assert len(reqs1) == 1 and reqs1[0]["kind"] == "command_execution", reqs1
                req1_id = reqs1[0]["request_id"]
                req1_sha = reqs1[0]["payload_sha256"]
                assert req1_id == sr1["id"]

                # Observing pending must leave the approval waiting (no implicit reject/resolve).
                wait_flag(ws, tid, "waitingOnApproval", present=True)

                # Wrong digest fails closed.
                run_harnctl(
                    fx, sock, "approval", "command",
                    "--thread", tid, "--attach",
                    "--request-id", str(req1_id), "--payload-sha256", "0" * 64, "--decision", "accept",
                    with_trace=False, expect_ok=False,
                )

                # Once-only accept resolves command approval and runs the command.
                dec1 = run_harnctl(
                    fx, sock, "approval", "command",
                    "--thread", tid, "--attach",
                    "--request-id", str(req1_id), "--payload-sha256", req1_sha, "--decision", "accept",
                )
                assert dec1["meta"] == {
                    "harness": "codex",
                    "namespace": "app-server",
                    "binding": "protocol.approval.command",
                    "implementation": "daemon",
                    "outcome": "dispatched",
                }
                assert dec1["result"]["decision"] == "accept"
                assert dec1["result"]["resolved"] is True
                done1 = ws.wait_for(
                    lambda m: m.get("method") == "turn/completed"
                    and (m.get("params") or {}).get("turn", {}).get("id") == t1
                )
                assert done1["params"]["turn"]["status"] == "completed"
                assert any(
                    "HARMLESS_CMD_OK" in r.function_call_outputs().get("call_cmd_1", "")
                    for r in fx.server.requests
                ), [r.function_call_outputs() for r in fx.server.requests]

                # Turn 2: repeat escalated command on SAME thread must still prompt (once-only, no persistent grant).
                fx.server.clear_requests()
                fx.server.queue_response(
                    exec_command_events(
                        "call_cmd_2",
                        f"/bin/sh -c 'touch {fx.project}/declined_cmd_2.txt && echo SHOULD_NOT_RUN'",
                        str(fx.project),
                        "r_cmd_2",
                        escalated=True,
                    )
                )
                fx.server.queue_text("cmd-declined-ok")
                t2 = ws.call(
                    "turn/start",
                    {"threadId": tid, "input": [{"type": "text", "text": "repeat escalated cmd", "text_elements": []}]},
                )["turn"]["id"]
                sr2 = ws.wait_for(lambda m: m.get("method") == "item/commandExecution/requestApproval")
                wait_flag(ws, tid, "waitingOnApproval", present=True)
                pend2 = run_harnctl(fx, sock, "approval", "pending", "--thread", tid, "--attach", with_trace=False)
                req2 = pend2["result"]["requests"][0]
                dec2 = run_harnctl(
                    fx, sock, "approval", "command",
                    "--thread", tid, "--attach",
                    "--request-id", str(req2["request_id"]), "--payload-sha256", req2["payload_sha256"],
                    "--decision", "decline",
                    with_trace=False,
                )
                assert dec2["result"]["resolved"] is True
                done2 = ws.wait_for(
                    lambda m: m.get("method") == "turn/completed"
                    and (m.get("params") or {}).get("turn", {}).get("id") == t2
                )
                assert done2["params"]["turn"]["status"] == "completed"
                assert not (fx.project / "declined_cmd_2.txt").exists()
                assert not any(
                    "SHOULD_NOT_RUN" in r.function_call_outputs().get("call_cmd_2", "")
                    for r in fx.server.requests
                )

                # Peer must also still prompt on escalated command (no cross-thread grant leakage).
                fx.server.clear_requests()
                fx.server.queue_response(
                    exec_command_events(
                        "call_peer_cmd",
                        f"/bin/sh -c 'touch {fx.project}/declined_peer.txt && echo PEER_SHOULD_NOT_RUN'",
                        str(fx.project),
                        "r_peer",
                        escalated=True,
                    )
                )
                fx.server.queue_text("peer-declined-ok")
                pt2 = ws.call(
                    "turn/start",
                    {"threadId": peer, "input": [{"type": "text", "text": "peer escalated", "text_elements": []}]},
                )["turn"]["id"]
                ws.wait_for(lambda m: m.get("method") == "item/commandExecution/requestApproval")
                wait_flag(ws, peer, "waitingOnApproval", present=True)
                p_pend = run_harnctl(fx, sock, "approval", "pending", "--thread", peer, "--attach", with_trace=False)
                p_req = p_pend["result"]["requests"][0]
                run_harnctl(
                    fx, sock, "approval", "command",
                    "--thread", peer, "--attach",
                    "--request-id", str(p_req["request_id"]), "--payload-sha256", p_req["payload_sha256"],
                    "--decision", "decline",
                    with_trace=False,
                )
                ws.wait_for(
                    lambda m: m.get("method") == "turn/completed"
                    and (m.get("params") or {}).get("turn", {}).get("id") == pt2
                )
                assert not (fx.project / "declined_peer.txt").exists()
                assert not any(
                    "PEER_SHOULD_NOT_RUN" in r.function_call_outputs().get("call_peer_cmd", "")
                    for r in fx.server.requests
                )

                # Turn 3: file-change approval, initiating client disconnects before CLI decline.
                fx.server.queue_response(
                    exec_command_events("call_fc_1", patch_cmd, str(fx.project), "r_fc_1")
                )
                fx.server.queue_text("fc-declined-ok")
                ws.call(
                    "turn/start",
                    {"threadId": tid, "input": [{"type": "text", "text": "apply patch", "text_elements": []}]},
                )
                sr_fc = ws.wait_for(lambda m: m.get("method") == "item/fileChange/requestApproval")
                assert sr_fc["params"]["threadId"] == tid

            # Initiating client disconnected; request remains pending and peer stays unaffected.
            with closing(LocalWs(sock)) as observer:
                wait_flag(observer, tid, "waitingOnApproval", present=True)
                assert "waitingOnApproval" not in read_thread(observer, peer)["status"].get("activeFlags", [])

                pend_fc = run_harnctl(fx, sock, "approval", "pending", "--thread", tid, "--attach", with_trace=False)
                fc_reqs = pend_fc["result"]["requests"]
                assert len(fc_reqs) == 1 and fc_reqs[0]["kind"] == "file_change", fc_reqs
                fc_id = fc_reqs[0]["request_id"]
                fc_sha = fc_reqs[0]["payload_sha256"]

                # Kind mismatch must fail closed.
                run_harnctl(
                    fx, sock, "approval", "command",
                    "--thread", tid, "--attach",
                    "--request-id", str(fc_id), "--payload-sha256", fc_sha, "--decision", "decline",
                    with_trace=False, expect_ok=False,
                )

                dec_fc = run_harnctl(
                    fx, sock, "approval", "file-change",
                    "--thread", tid, "--attach",
                    "--request-id", str(fc_id), "--payload-sha256", fc_sha, "--decision", "decline",
                )
                assert dec_fc["meta"] == {
                    "harness": "codex",
                    "namespace": "app-server",
                    "binding": "protocol.approval.file_change",
                    "implementation": "daemon",
                    "outcome": "dispatched",
                }
                assert dec_fc["result"]["decision"] == "decline"
                assert dec_fc["result"]["resolved"] is True
                wait_idle(observer, tid)
                assert not (fx.project / "probe_declined.txt").exists()
                observer.call("thread/resume", {"threadId": tid, "excludeTurns": True})

                # Turn 4: file-change accept applies once and still requires approval on a repeat patch.
                accept_patch = (
                    "apply_patch <<'EOF'\n"
                    "*** Begin Patch\n"
                    "*** Add File: probe_accepted.txt\n"
                    "+accepted\n"
                    "*** End Patch\n"
                    "EOF"
                )
                fx.server.queue_response(
                    exec_command_events("call_fc_acc", accept_patch, str(fx.project), "r_fc_acc")
                )
                fx.server.queue_text("fc-accepted-ok")
                t4 = observer.call(
                    "turn/start",
                    {"threadId": tid, "input": [{"type": "text", "text": "apply accepted patch", "text_elements": []}]},
                )["turn"]["id"]
                observer.wait_for(lambda m: m.get("method") == "item/fileChange/requestApproval")
                wait_flag(observer, tid, "waitingOnApproval", present=True)
                pend_fc_acc = run_harnctl(fx, sock, "approval", "pending", "--thread", tid, "--attach", with_trace=False)
                fc_acc = pend_fc_acc["result"]["requests"][0]
                dec_fc_acc = run_harnctl(
                    fx, sock, "approval", "file-change",
                    "--thread", tid, "--attach",
                    "--request-id", str(fc_acc["request_id"]), "--payload-sha256", fc_acc["payload_sha256"],
                    "--decision", "accept",
                    with_trace=False,
                )
                assert dec_fc_acc["result"]["resolved"] is True
                done4 = observer.wait_for(
                    lambda m: m.get("method") == "turn/completed"
                    and (m.get("params") or {}).get("turn", {}).get("id") == t4
                )
                assert done4["params"]["turn"]["status"] == "completed"
                assert (fx.project / "probe_accepted.txt").read_text(encoding="utf-8") == "accepted\n"
                (fx.project / "probe_accepted.txt").unlink()

                # Repeat file-change must still prompt (once-only, no persistent file-change grant).
                fx.server.queue_response(
                    exec_command_events("call_fc_rep", patch_cmd, str(fx.project), "r_fc_rep")
                )
                fx.server.queue_text("fc-repeat-declined")
                t5 = observer.call(
                    "turn/start",
                    {"threadId": tid, "input": [{"type": "text", "text": "repeat patch", "text_elements": []}]},
                )["turn"]["id"]
                observer.wait_for(lambda m: m.get("method") == "item/fileChange/requestApproval")
                wait_flag(observer, tid, "waitingOnApproval", present=True)
                pend_fc_rep = run_harnctl(fx, sock, "approval", "pending", "--thread", tid, "--attach", with_trace=False)
                fc_rep = pend_fc_rep["result"]["requests"][0]
                run_harnctl(
                    fx, sock, "approval", "file-change",
                    "--thread", tid, "--attach",
                    "--request-id", str(fc_rep["request_id"]), "--payload-sha256", fc_rep["payload_sha256"],
                    "--decision", "decline",
                    with_trace=False,
                )
                observer.wait_for(
                    lambda m: m.get("method") == "turn/completed"
                    and (m.get("params") or {}).get("turn", {}).get("id") == t5
                )
                assert not (fx.project / "probe_declined.txt").exists()

                # Leave an unanswered pending approval on a thread before daemon exit (normal or SIGKILL).
                abandoned = observer.call(
                    "thread/start",
                    {
                        "cwd": str(fx.project),
                        "model": fx.model,
                        "approvalPolicy": "on-request",
                        "sandbox": "read-only",
                    },
                )["thread"]["id"]
                fx.server.queue_response(
                    exec_command_events("call_abandon", "/bin/sh -c 'echo ABANDONED'", str(fx.project), "r_ab", escalated=True)
                )
                observer.call(
                    "turn/start",
                    {"threadId": abandoned, "input": [{"type": "text", "text": "abandoned approval", "text_elements": []}]},
                )
                observer.wait_for(lambda m: m.get("method") == "item/commandExecution/requestApproval")
                wait_flag(observer, abandoned, "waitingOnApproval", present=True)
                pend_ab = run_harnctl(fx, sock, "approval", "pending", "--thread", abandoned, "--attach", with_trace=False)
                assert len(pend_ab["result"]["requests"]) == 1

        # Fresh daemon on same CODEX_HOME: zero approval residue, no leaked grants, clean config.
        with owned_daemon(fx, force_exit=False) as fresh_sock:
            with closing(LocalWs(fresh_sock)) as fresh_ws:
                fresh_tid = fresh_ws.call(
                    "thread/start",
                    {
                        "cwd": str(fx.project),
                        "model": fx.model,
                        "approvalPolicy": "on-request",
                        "sandbox": "read-only",
                    },
                )["thread"]["id"]
                assert "waitingOnApproval" not in read_thread(fresh_ws, fresh_tid)["status"].get("activeFlags", [])
                assert abandoned not in fresh_ws.call("thread/loaded/list", {})["data"]
                run_plain_turn(fx, fresh_ws, fresh_tid, "fresh plain turn")

                # Escalated command on fresh thread must still require approval (no leaked grant).
                fx.server.clear_requests()
                fx.server.queue_response(
                    exec_command_events(
                        "call_fresh_esc",
                        f"/bin/sh -c 'touch {fx.project}/declined_fresh.txt && echo FRESH_NO_AUTO'",
                        str(fx.project),
                        "r_fr",
                        escalated=True,
                    )
                )
                fx.server.queue_text("fresh-declined-ok")
                ft = fresh_ws.call(
                    "turn/start",
                    {"threadId": fresh_tid, "input": [{"type": "text", "text": "fresh escalated", "text_elements": []}]},
                )["turn"]["id"]
                fresh_ws.wait_for(lambda m: m.get("method") == "item/commandExecution/requestApproval")
                wait_flag(fresh_ws, fresh_tid, "waitingOnApproval", present=True)
                f_pend = run_harnctl(fx, fresh_sock, "approval", "pending", "--thread", fresh_tid, "--attach", with_trace=False)
                f_req = f_pend["result"]["requests"][0]
                run_harnctl(
                    fx, fresh_sock, "approval", "command",
                    "--thread", fresh_tid, "--attach",
                    "--request-id", str(f_req["request_id"]), "--payload-sha256", f_req["payload_sha256"],
                    "--decision", "decline",
                    with_trace=False,
                )
                fresh_ws.wait_for(
                    lambda m: m.get("method") == "turn/completed"
                    and (m.get("params") or {}).get("turn", {}).get("id") == ft
                )
                assert not (fx.project / "declined_fresh.txt").exists()
                assert not any(
                    "FRESH_NO_AUTO" in r.function_call_outputs().get("call_fresh_esc", "")
                    for r in fx.server.requests
                )
                assert not (fx.project / "probe_declined.txt").exists()
                assert cfg.read_bytes() == original_cfg
                assert not fx.server.unexpected_requests
