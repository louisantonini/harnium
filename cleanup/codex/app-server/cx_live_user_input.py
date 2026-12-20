"""User input pending and reply leave no residue across peers or daemon restarts."""
MEMBERS = ["protocol.tool.request_user_input", "protocol.tool.request_user_input.pending"]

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


def user_input_events(call_id: str, question: str, response_id: str):
    args = json.dumps({
        "questions": [{
            "id": "confirm_path",
            "header": "Confirm",
            "question": question,
            "options": [
                {"label": "Yes (Recommended)", "description": "Continue."},
                {"label": "No", "description": "Stop."},
            ],
        }]
    })
    return [
        ev_response_created(response_id),
        ev_function_call(call_id, "request_user_input", args),
        ev_completed(response_id),
    ]


class LocalWs:
    """Minimal RFC6455 client over AF_UNIX that separates RPC replies from server requests."""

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
        self.call("initialize", {"clientInfo": {"name": "codex-ui-cleanup", "version": "0.1.0"}})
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


with CodexFixture() as fx:
    cfg = fx.codex_home / "config.toml"
    cfg_text = cfg.read_text(encoding="utf-8")
    assert "plugins = false" in cfg_text
    cfg_text = cfg_text.replace(
        "plugins = false",
        "plugins = false\ndefault_mode_request_user_input = true",
        1,
    )
    cfg.write_text(cfg_text, encoding="utf-8")
    original_cfg = cfg.read_bytes()

    for forced in (False, True):
        with owned_daemon(fx, force_exit=forced) as sock:
            with closing(LocalWs(sock)) as ws:
                tid = ws.call("thread/start", {"cwd": str(fx.project), "model": fx.model})["thread"]["id"]
                peer = ws.call("thread/start", {"cwd": str(fx.project), "model": fx.model})["thread"]["id"]

                # Precondition guard: idle thread fails closed without --attach or waitingOnUserInput.
                run_harnctl(fx, sock, "user-input", "pending", "--thread", tid, with_trace=False, expect_ok=False)
                run_harnctl(fx, sock, "user-input", "pending", "--thread", tid, "--attach", with_trace=False, expect_ok=False)

                # Turn 1: connected driver triggers request_user_input -> peer isolation -> observe -> reply.
                fx.server.clear_requests()
                fx.server.queue_response(user_input_events("call_ui_1", "Continue?", "r_ui_1"))
                fx.server.queue_text("ui-1-done")
                t1 = ws.call(
                    "turn/start",
                    {"threadId": tid, "input": [{"type": "text", "text": "ask user 1", "text_elements": []}]},
                )["turn"]["id"]
                sr1 = ws.wait_for(lambda m: m.get("method") == "item/tool/requestUserInput")
                assert sr1["params"]["threadId"] == tid
                wait_flag(ws, tid, "waitingOnUserInput", present=True)

                # Peer thread on same daemon has no waiting flag and completes a concurrent turn.
                assert "waitingOnUserInput" not in read_thread(ws, peer)["status"].get("activeFlags", [])
                fx.server.queue_text("peer-ui-ok")
                peer_t = ws.call(
                    "turn/start",
                    {"threadId": peer, "input": [{"type": "text", "text": "peer check", "text_elements": []}]},
                )["turn"]["id"]
                peer_done = ws.wait_for(
                    lambda m: m.get("method") == "turn/completed"
                    and (m.get("params") or {}).get("turn", {}).get("id") == peer_t
                )
                assert peer_done["params"]["turn"]["status"] == "completed"

                pend1 = run_harnctl(fx, sock, "user-input", "pending", "--thread", tid, "--attach")
                assert pend1["meta"] == {
                    "harness": "codex",
                    "namespace": "app-server",
                    "binding": "protocol.tool.request_user_input.pending",
                    "implementation": "daemon",
                    "outcome": "observed",
                }
                reqs1 = pend1["result"]["requests"]
                assert len(reqs1) == 1, reqs1
                req1_id = reqs1[0]["request_id"]
                req1_sha = reqs1[0]["payload_sha256"]
                assert req1_id == sr1["id"]

                # Observing pending must leave request unanswered.
                wait_flag(ws, tid, "waitingOnUserInput", present=True)

                # Wrong digest fails closed without answering.
                run_harnctl(
                    fx, sock, "user-input", "reply",
                    "--thread", tid, "--attach",
                    "--request-id", str(req1_id), "--payload-sha256", "0" * 64,
                    "--answers-json", json.dumps({"confirm_path": {"choice": "Yes (Recommended)"}}),
                    with_trace=False, expect_ok=False,
                )

                rep1 = run_harnctl(
                    fx, sock, "user-input", "reply",
                    "--thread", tid, "--attach",
                    "--request-id", str(req1_id), "--payload-sha256", req1_sha,
                    "--answers-json", json.dumps({"confirm_path": {"choice": "Yes (Recommended)"}}),
                )
                assert rep1["meta"] == {
                    "harness": "codex",
                    "namespace": "app-server",
                    "binding": "protocol.tool.request_user_input",
                    "implementation": "daemon",
                    "outcome": "dispatched",
                }
                assert rep1["result"]["resolved"] is True
                done1 = ws.wait_for(
                    lambda m: m.get("method") == "turn/completed"
                    and (m.get("params") or {}).get("turn", {}).get("id") == t1
                )
                assert done1["params"]["turn"]["status"] == "completed"
                outputs1 = {}
                for req in fx.server.requests:
                    outputs1.update(req.function_call_outputs())
                assert "call_ui_1" in outputs1, fx.server.requests
                assert json.loads(outputs1["call_ui_1"])["answers"]["confirm_path"]["answers"] == ["Yes (Recommended)"]

                # Turn 2: initiating client disconnects while waiting, CLI still observes and replies cleanly.
                fx.server.clear_requests()
                fx.server.queue_response(user_input_events("call_ui_2", "Continue after disconnect?", "r_ui_2"))
                fx.server.queue_text("ui-2-done")
                ws.call(
                    "turn/start",
                    {"threadId": tid, "input": [{"type": "text", "text": "ask user 2", "text_elements": []}]},
                )
                ws.wait_for(lambda m: m.get("method") == "item/tool/requestUserInput")

            with closing(LocalWs(sock)) as observer:
                wait_flag(observer, tid, "waitingOnUserInput", present=True)
                assert "waitingOnUserInput" not in read_thread(observer, peer)["status"].get("activeFlags", [])
                pend2 = run_harnctl(fx, sock, "user-input", "pending", "--thread", tid, "--attach", with_trace=False)
                req2 = pend2["result"]["requests"][0]
                rep2 = run_harnctl(
                    fx, sock, "user-input", "reply",
                    "--thread", tid, "--attach",
                    "--request-id", str(req2["request_id"]), "--payload-sha256", req2["payload_sha256"],
                    "--answers-json", json.dumps({"confirm_path": {"choice": "No"}}),
                    with_trace=False,
                )
                assert rep2["result"]["resolved"] is True
                wait_idle(observer, tid)
                outputs2 = {}
                for req in fx.server.requests:
                    outputs2.update(req.function_call_outputs())
                assert "call_ui_2" in outputs2, fx.server.requests
                assert json.loads(outputs2["call_ui_2"])["answers"]["confirm_path"]["answers"] == ["No"]

                # Leave an unanswered user-input request on an abandoned thread before daemon exit.
                abandoned = observer.call("thread/start", {"cwd": str(fx.project), "model": fx.model})["thread"]["id"]
                fx.server.queue_response(user_input_events("call_ui_ab", "Abandoned?", "r_ui_ab"))
                observer.call(
                    "turn/start",
                    {"threadId": abandoned, "input": [{"type": "text", "text": "abandoned prompt", "text_elements": []}]},
                )
                observer.wait_for(lambda m: m.get("method") == "item/tool/requestUserInput")
                wait_flag(observer, abandoned, "waitingOnUserInput", present=True)
                pend_ab = run_harnctl(fx, sock, "user-input", "pending", "--thread", abandoned, "--attach", with_trace=False)
                assert len(pend_ab["result"]["requests"]) == 1

        # Fresh daemon on same CODEX_HOME: zero waiting residue and normal turns work cleanly.
        with owned_daemon(fx, force_exit=False) as fresh_sock:
            with closing(LocalWs(fresh_sock)) as fresh_ws:
                fresh_tid = fresh_ws.call("thread/start", {"cwd": str(fx.project), "model": fx.model})["thread"]["id"]
                assert "waitingOnUserInput" not in read_thread(fresh_ws, fresh_tid)["status"].get("activeFlags", [])
                assert abandoned not in fresh_ws.call("thread/loaded/list", {})["data"]
                run_harnctl(
                    fx, fresh_sock, "user-input", "pending", "--thread", fresh_tid, "--attach",
                    with_trace=False, expect_ok=False,
                )
                fx.server.clear_requests()
                fx.server.queue_text("fresh-ui-ok")
                ft = fresh_ws.call(
                    "turn/start",
                    {"threadId": fresh_tid, "input": [{"type": "text", "text": "fresh turn", "text_elements": []}]},
                )["turn"]["id"]
                fdone = fresh_ws.wait_for(
                    lambda m: m.get("method") == "turn/completed"
                    and (m.get("params") or {}).get("turn", {}).get("id") == ft
                )
                assert fdone["params"]["turn"]["status"] == "completed"
                assert cfg.read_bytes() == original_cfg
                assert not fx.server.unexpected_requests
