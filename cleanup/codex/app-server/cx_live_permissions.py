"""Permissions approval decisions are turn-scoped and leave no residue across disconnect or daemon restarts."""
MEMBERS = ["protocol.approval.permissions"]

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
)

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE = [f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else []


def request_permissions_events(call_id: str, reason: str, response_id: str):
    args = json.dumps(
        {
            "reason": reason,
            "permissions": {
                "file_system": {
                    "write": ["."],
                }
            },
        }
    )
    return [
        ev_response_created(response_id),
        ev_function_call(call_id, "request_permissions", args),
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
        self.call("initialize", {"clientInfo": {"name": "codex-perm-cleanup", "version": "0.1.0"}})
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


def start_thread(ws: LocalWs, fx: CodexFixture) -> str:
    return ws.call(
        "thread/start",
        {
            "cwd": str(fx.project),
            "model": fx.model,
            "approvalPolicy": "on-request",
            "sandbox": "read-only",
        },
    )["thread"]["id"]


def run_plain_turn(fx: CodexFixture, ws: LocalWs, thread_id: str, prompt: str):
    fx.server.clear_requests()
    fx.server.queue_text("plain-ok")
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
    assert "[features]\nplugins = false" in cfg_text
    cfg_text = cfg_text.replace(
        'approval_policy = "never"',
        'approval_policy = "on-request"\nsandbox_mode = "read-only"',
        1,
    )
    cfg_text = cfg_text.replace(
        "[features]\nplugins = false",
        "[features]\nplugins = false\nrequest_permissions_tool = true",
        1,
    )
    cfg_text += f'\n[projects.{json.dumps(str(fx.project))}]\ntrust_level = "trusted"\n'
    cfg.write_text(cfg_text, encoding="utf-8")
    original_cfg = cfg.read_bytes()

    for forced in (False, True):
        with owned_daemon(fx, force_exit=forced) as sock:
            with closing(LocalWs(sock)) as ws:
                tid = start_thread(ws, fx)
                peer = start_thread(ws, fx)
                run_plain_turn(fx, ws, peer, "peer seed")

                # Turn 1: trigger real item/permissions/requestApproval, then disconnect initiating client.
                fx.server.clear_requests()
                fx.server.queue_response(
                    request_permissions_events("call_perm_1", "Allow temporary write to workspace", "r_p1")
                )
                t1 = ws.call(
                    "turn/start",
                    {"threadId": tid, "input": [{"type": "text", "text": "request write permission", "text_elements": []}]},
                )["turn"]["id"]
                sr1 = ws.wait_for(lambda m: m.get("method") == "item/permissions/requestApproval")
                assert sr1["params"]["threadId"] == tid
                assert sr1["params"]["turnId"] == t1
                req1_id = sr1["id"]
                item1_id = sr1["params"]["itemId"]
                wait_flag(ws, tid, "waitingOnApproval", present=True)

            # Initiating client disconnected; pending request stays active and peer stays unaffected.
            with closing(LocalWs(sock)) as observer:
                wait_flag(observer, tid, "waitingOnApproval", present=True)
                assert "waitingOnApproval" not in read_thread(observer, peer)["status"].get("activeFlags", [])

                # Sibling peer thread runs a normal turn concurrently while tid waits on permissions.
                observer.call("thread/resume", {"threadId": peer, "excludeTurns": True})
                run_plain_turn(fx, observer, peer, "peer concurrent")

                # Fail-closed precondition guards must not resolve or disturb pending request.
                run_harnctl(
                    fx, sock, "approval", "permissions",
                    "--thread", tid, "--request-id", str(req1_id),
                    "--turn", t1, "--item", item1_id, "--decision", "grant",
                    with_trace=False, expect_ok=False,
                )
                run_harnctl(
                    fx, sock, "approval", "permissions",
                    "--thread", tid, "--attach", "--request-id", str(req1_id),
                    "--turn", "wrong_turn", "--item", item1_id, "--decision", "grant",
                    with_trace=False, expect_ok=False,
                )
                run_harnctl(
                    fx, sock, "approval", "permissions",
                    "--thread", tid, "--attach", "--request-id", str(req1_id),
                    "--turn", t1, "--item", "wrong_item", "--decision", "grant",
                    with_trace=False, expect_ok=False,
                )
                run_harnctl(
                    fx, sock, "approval", "permissions",
                    "--thread", tid, "--attach", "--request-id", str(req1_id),
                    "--turn", t1, "--item", item1_id, "--payload-sha256", "0" * 64, "--decision", "grant",
                    with_trace=False, expect_ok=False,
                )
                wait_flag(observer, tid, "waitingOnApproval", present=True)

                # Guarded one-time turn-scoped grant resolves Turn 1 via loopback daemon.
                fx.server.clear_requests()
                fx.server.queue_text("perm-granted-ok")
                dec1 = run_harnctl(
                    fx, sock, "approval", "permissions",
                    "--thread", tid, "--attach",
                    "--request-id", str(req1_id), "--turn", t1, "--item", item1_id,
                    "--decision", "grant",
                )
                assert dec1["meta"] == {
                    "harness": "codex",
                    "namespace": "app-server",
                    "binding": "protocol.approval.permissions",
                    "implementation": "daemon",
                    "outcome": "dispatched",
                }
                assert dec1["result"]["thread_id"] == tid
                assert dec1["result"]["turn_id"] == t1
                assert dec1["result"]["item_id"] == item1_id
                assert dec1["result"]["request_id"] == req1_id
                assert dec1["result"]["decision"] == "grant"
                assert dec1["result"]["scope"] == "turn"
                assert dec1["result"]["resolved"] is True
                assert dec1["result"]["granted_permissions"]["fileSystem"]["write"] == [str(fx.project)]

                wait_idle(observer, tid)
                assert any(
                    str(fx.project) in r.function_call_outputs().get("call_perm_1", "")
                    for r in fx.server.requests
                ), [r.function_call_outputs() for r in fx.server.requests]

                # Turn 2 on SAME thread must still prompt (turn-scoped only, no session persistence).
                observer.call("thread/resume", {"threadId": tid, "excludeTurns": True})
                fx.server.clear_requests()
                fx.server.queue_response(
                    request_permissions_events("call_perm_2", "Allow second temporary write", "r_p2")
                )
                fx.server.queue_text("perm-declined-ok")
                t2 = observer.call(
                    "turn/start",
                    {"threadId": tid, "input": [{"type": "text", "text": "repeat write permission", "text_elements": []}]},
                )["turn"]["id"]
                sr2 = observer.wait_for(lambda m: m.get("method") == "item/permissions/requestApproval")
                assert sr2["params"]["threadId"] == tid and sr2["params"]["turnId"] == t2
                wait_flag(observer, tid, "waitingOnApproval", present=True)
                dec2 = run_harnctl(
                    fx, sock, "approval", "permissions",
                    "--thread", tid, "--attach",
                    "--request-id", str(sr2["id"]), "--turn", t2, "--item", sr2["params"]["itemId"],
                    "--decision", "decline",
                    with_trace=False,
                )
                assert dec2["result"]["decision"] == "decline"
                assert dec2["result"]["scope"] == "turn"
                assert dec2["result"]["granted_permissions"] == {}
                assert dec2["result"]["resolved"] is True
                done2 = observer.wait_for(
                    lambda m: m.get("method") == "turn/completed"
                    and (m.get("params") or {}).get("turn", {}).get("id") == t2
                )
                assert done2["params"]["turn"]["status"] == "completed"
                assert not any(
                    str(fx.project) in r.function_call_outputs().get("call_perm_2", "")
                    for r in fx.server.requests
                ), [r.function_call_outputs() for r in fx.server.requests]

                # Peer thread must also prompt (no cross-thread permission grant leakage).
                fx.server.clear_requests()
                fx.server.queue_response(
                    request_permissions_events("call_perm_peer", "Allow peer temporary write", "r_peer")
                )
                fx.server.queue_text("peer-declined-ok")
                pt2 = observer.call(
                    "turn/start",
                    {"threadId": peer, "input": [{"type": "text", "text": "peer write permission", "text_elements": []}]},
                )["turn"]["id"]
                sr_peer = observer.wait_for(lambda m: m.get("method") == "item/permissions/requestApproval")
                assert sr_peer["params"]["threadId"] == peer and sr_peer["params"]["turnId"] == pt2
                wait_flag(observer, peer, "waitingOnApproval", present=True)
                dec_peer = run_harnctl(
                    fx, sock, "approval", "permissions",
                    "--thread", peer, "--attach",
                    "--request-id", str(sr_peer["id"]), "--turn", pt2, "--item", sr_peer["params"]["itemId"],
                    "--decision", "decline",
                    with_trace=False,
                )
                assert dec_peer["result"]["resolved"] is True
                done_peer = observer.wait_for(
                    lambda m: m.get("method") == "turn/completed"
                    and (m.get("params") or {}).get("turn", {}).get("id") == pt2
                )
                assert done_peer["params"]["turn"]["status"] == "completed"

                # Leave an unanswered pending permissions request before daemon exit (normal or SIGKILL).
                abandoned = start_thread(observer, fx)
                fx.server.queue_response(
                    request_permissions_events("call_perm_ab", "Abandoned permission request", "r_ab")
                )
                observer.call(
                    "turn/start",
                    {"threadId": abandoned, "input": [{"type": "text", "text": "abandoned permission", "text_elements": []}]},
                )
                observer.wait_for(lambda m: m.get("method") == "item/permissions/requestApproval")
                wait_flag(observer, abandoned, "waitingOnApproval", present=True)

        # Fresh daemon on same CODEX_HOME: zero approval residue, no leaked grants, clean config.
        with owned_daemon(fx, force_exit=False) as fresh_sock:
            with closing(LocalWs(fresh_sock)) as fresh_ws:
                fresh_tid = start_thread(fresh_ws, fx)
                assert "waitingOnApproval" not in read_thread(fresh_ws, fresh_tid)["status"].get("activeFlags", [])
                assert abandoned not in fresh_ws.call("thread/loaded/list", {})["data"]
                run_plain_turn(fx, fresh_ws, fresh_tid, "fresh plain turn")

                # Fresh thread must still prompt for permissions (no leaked grant across daemon restart).
                fx.server.clear_requests()
                fx.server.queue_response(
                    request_permissions_events("call_perm_fresh", "Fresh permission check", "r_fr")
                )
                fx.server.queue_text("fresh-declined-ok")
                ft = fresh_ws.call(
                    "turn/start",
                    {"threadId": fresh_tid, "input": [{"type": "text", "text": "fresh write permission", "text_elements": []}]},
                )["turn"]["id"]
                sr_fr = fresh_ws.wait_for(lambda m: m.get("method") == "item/permissions/requestApproval")
                assert sr_fr["params"]["threadId"] == fresh_tid and sr_fr["params"]["turnId"] == ft
                wait_flag(fresh_ws, fresh_tid, "waitingOnApproval", present=True)
                dec_fr = run_harnctl(
                    fx, fresh_sock, "approval", "permissions",
                    "--thread", fresh_tid, "--attach",
                    "--request-id", str(sr_fr["id"]), "--turn", ft, "--item", sr_fr["params"]["itemId"],
                    "--decision", "decline",
                    with_trace=False,
                )
                assert dec_fr["result"]["resolved"] is True
                fresh_ws.wait_for(
                    lambda m: m.get("method") == "turn/completed"
                    and (m.get("params") or {}).get("turn", {}).get("id") == ft
                )

                # Resumed tid also returns cleanly to idle with no stuck pending state.
                fresh_ws.call("thread/resume", {"threadId": tid})
                wait_idle(fresh_ws, tid)
                assert cfg.read_bytes() == original_cfg
                assert not (fx.codex_home / "auth.json").exists()
                assert not fx.server.unexpected_requests
