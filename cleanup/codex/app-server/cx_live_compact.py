"""Context compaction dispatch leaves no residue across peers, client disconnect, or daemon restarts."""
MEMBERS = ["session.thread.compact.start"]

import base64
from contextlib import closing, contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import socket
import struct
import subprocess
import sys
import threading
import time

from codex_fixture import (
    CodexFixture,
    _read_request_body,
    encode_sse,
    text_response,
)

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE = [f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else []


class GatedResponsesServer:
    """Loopback Responses SSE server that can hold specific requests open on threading.Events."""

    def __init__(self):
        self._lock = threading.Lock()
        self._plan = []
        self.requests = []
        self.unexpected = []
        self._counter = 0
        self._httpd = None
        self._thread = None

    @property
    def port(self):
        return self._httpd.server_port

    @property
    def url(self):
        return f"http://127.0.0.1:{self.port}"

    @property
    def base_url(self):
        return f"{self.url}/v1"

    def queue_step(self, text: str, *, hold: threading.Event | None = None, on_request: threading.Event | None = None):
        with self._lock:
            self._counter += 1
            n = self._counter
            self._plan.append({
                "events": text_response(text, response_id=f"resp_cp_{n}", item_id=f"msg_cp_{n}"),
                "hold": hold,
                "on_request": on_request,
            })

    def clear_requests(self):
        with self._lock:
            self.requests.clear()

    def __enter__(self):
        server = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, format, *args):
                pass

            def do_POST(self):
                if self.path not in ("/v1/responses", "/responses"):
                    with server._lock:
                        server.unexpected.append((self.command, self.path))
                    self.send_response(404)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return

                raw = _read_request_body(self)
                body = json.loads(raw.decode("utf-8")) if raw else None
                headers = {k.lower(): v for k, v in self.headers.items()}
                with server._lock:
                    server._counter += 1
                    n = server._counter
                    server.requests.append({"path": self.path, "headers": headers, "body": body})
                    step = server._plan.pop(0) if server._plan else None

                if step is None:
                    events = text_response("fallback-ok", response_id=f"resp_fb_{n}", item_id=f"msg_fb_{n}")
                    hold = None
                    on_request = None
                else:
                    events = step["events"]
                    hold = step["hold"]
                    on_request = step["on_request"]

                if on_request is not None:
                    on_request.set()

                if hold is not None:
                    first_chunk = encode_sse(events[:2])
                    rest_chunk = encode_sse(events[2:])
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Cache-Control", "no-cache")
                    self.send_header("Connection", "close")
                    self.end_headers()
                    try:
                        self.wfile.write(first_chunk)
                        self.wfile.flush()
                        hold.wait(timeout=15.0)
                        self.wfile.write(rest_chunk)
                        self.wfile.flush()
                    except (BrokenPipeError, ConnectionResetError, OSError):
                        pass
                    return

                payload = encode_sse(events)
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Cache-Control", "no-cache")
                self.send_header("Content-Length", str(len(payload)))
                self.send_header("Connection", "close")
                self.end_headers()
                try:
                    self.wfile.write(payload)
                    self.wfile.flush()
                except (BrokenPipeError, ConnectionResetError, OSError):
                    pass

            def do_GET(self):
                with server._lock:
                    server.unexpected.append((self.command, self.path))
                self.send_response(404)
                self.send_header("Content-Length", "0")
                self.end_headers()

        self._httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._httpd.daemon_threads = True
        self._thread = threading.Thread(target=self._httpd.serve_forever, daemon=True)
        self._thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        if self._httpd is not None:
            self._httpd.shutdown()
            self._httpd.server_close()
            self._httpd = None
        if self._thread is not None:
            self._thread.join(timeout=5)
            self._thread = None


class LocalWs:
    """Minimal RFC6455 client over AF_UNIX."""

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
        self._notifications = []
        self.call("initialize", {"clientInfo": {"name": "codex-compact-cleanup", "version": "0.1.0"}})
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
            if "method" in reply and "id" not in reply:
                self._notifications.append(reply)

    def wait_for(self, predicate, *, desc: str, timeout: float = 10.0) -> dict:
        deadline = time.monotonic() + timeout
        while True:
            for idx, notif in enumerate(self._notifications):
                if predicate(notif):
                    return self._notifications.pop(idx)
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError(f"timed out waiting for {desc}; buffered={self._notifications[-8:]}")
            self._sock.settimeout(min(remaining, 1.0))
            try:
                msg = self._recv()
            except socket.timeout:
                continue
            if "method" in msg and "id" not in msg:
                self._notifications.append(msg)

    def wait_turn(self, method: str, thread_id: str, turn_id: str, timeout: float = 10.0) -> str:
        notif = self.wait_for(
            lambda n: (
                n.get("method") == method
                and (n.get("params") or {}).get("threadId") == thread_id
                and ((n.get("params") or {}).get("turn") or {}).get("id") == turn_id
            ),
            desc=f"{method} on {thread_id}/{turn_id}",
            timeout=timeout,
        )
        return ((notif.get("params") or {}).get("turn") or {}).get("status")

    def wait_compaction(self, method: str, thread_id: str, timeout: float = 10.0) -> dict:
        notif = self.wait_for(
            lambda n: (
                n.get("method") == method
                and (n.get("params") or {}).get("threadId") == thread_id
                and ((n.get("params") or {}).get("item") or {}).get("type") == "contextCompaction"
            ),
            desc=f"{method} contextCompaction on {thread_id}",
            timeout=timeout,
        )
        return notif["params"]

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


def wait_idle(ws: LocalWs, thread_id: str, timeout: float = 10.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if ws.call("thread/read", {"threadId": thread_id, "includeTurns": False})["thread"]["status"]["type"] == "idle":
            return
        time.sleep(0.05)
    raise AssertionError(f"timed out waiting for thread {thread_id} idle")


with CodexFixture() as fx, GatedResponsesServer() as gated:
    cfg = fx.codex_home / "config.toml"
    cfg_text = cfg.read_text(encoding="utf-8")
    cfg_text = cfg_text.replace(json.dumps(fx.server.url + "/backend-api/"), json.dumps(gated.url + "/backend-api/"), 1)
    cfg_text = cfg_text.replace(json.dumps(fx.server.base_url), json.dumps(gated.base_url), 1)
    cfg_text += f'\n[projects.{json.dumps(str(fx.project))}]\ntrust_level = "trusted"\n'
    cfg.write_text(cfg_text, encoding="utf-8")
    original_cfg = cfg.read_bytes()

    # Phase 1: Graceful daemon lifecycle — guard active turn, async dispatch, peer isolation,
    # non-implicit-resume on fresh daemon, and persisted summary only on compacted thread.
    active_gate = threading.Event()
    compact_seen = threading.Event()
    compact_gate = threading.Event()
    summary_marker = "CLEANUP_COMPACT_SUMMARY_0179"

    gated.queue_step("seed-reply-ok")
    gated.queue_step("held-turn-ok", hold=active_gate)
    gated.queue_step(summary_marker, hold=compact_gate, on_request=compact_seen)

    try:
        with owned_daemon(fx, force_exit=False) as sock1:
            with closing(LocalWs(sock1)) as ws:
                tid = ws.call("thread/start", {"cwd": str(fx.project), "model": fx.model})["thread"]["id"]
                peer = ws.call("thread/start", {"cwd": str(fx.project), "model": fx.model})["thread"]["id"]

                seed_turn = ws.call(
                    "turn/start",
                    {"threadId": tid, "input": [{"type": "text", "text": "seed compaction history", "text_elements": []}]},
                )["turn"]["id"]
                assert ws.wait_turn("turn/completed", tid, seed_turn) == "completed"

                # Active-turn guard must fail closed without dispatching compaction.
                held_turn = ws.call(
                    "turn/start",
                    {"threadId": tid, "input": [{"type": "text", "text": "hold active turn", "text_elements": []}]},
                )["turn"]["id"]
                assert ws.wait_turn("turn/started", tid, held_turn) == "inProgress"
                busy = run_harnctl(fx, sock1, "session", "compact", "--thread", tid, with_trace=False, expect_ok=False)
                assert "already has an active turn" in busy.stderr, busy.stderr
                assert not compact_seen.is_set()

                active_gate.set()
                assert ws.wait_turn("turn/completed", tid, held_turn) == "completed"

                # Dispatch compaction while compact_gate holds completion.
                res = run_harnctl(fx, sock1, "session", "compact", "--thread", tid)
                assert res["meta"] == {
                    "harness": "codex",
                    "namespace": "app-server",
                    "binding": "session.thread.compact.start",
                    "implementation": "daemon",
                    "outcome": "dispatched",
                }
                assert res["result"]["thread_id"] == tid
                assert res["result"]["status"] == "dispatched"
                assert res["result"]["completed"] is False
                assert not compact_gate.is_set()
                started = ws.wait_compaction("item/started", tid)
                assert compact_seen.wait(timeout=10.0)

                # Peer thread on the same daemon stays unaffected and runs concurrently without summary leakage.
                gated.clear_requests()
                gated.queue_step("peer-concurrent-ok")
                peer_turn = ws.call(
                    "turn/start",
                    {"threadId": peer, "input": [{"type": "text", "text": "peer concurrent", "text_elements": []}]},
                )["turn"]["id"]
                assert ws.wait_turn("turn/completed", peer, peer_turn) == "completed"
                assert summary_marker not in json.dumps(gated.requests[-1]["body"]["input"])

                # Release compaction and verify clean completion.
                compact_gate.set()
                completed = ws.wait_compaction("item/completed", tid)
                assert started["item"]["id"] == completed["item"]["id"]
                assert ws.wait_turn("turn/completed", tid, started["turnId"]) == "completed"
    finally:
        active_gate.set()
        compact_gate.set()

    # Stopped socket must fail closed without auto-starting a daemon.
    run_harnctl(fx, sock1, "session", "compact", "--thread", tid, with_trace=False, expect_ok=False)
    assert not sock1.exists() and not sock1.is_symlink()

    # Phase 2: Fresh daemon after graceful exit — notLoaded rejection, no leakage to new threads,
    # summary survives on compacted thread, and abrupt SIGKILL mid-compaction leaves no corruption.
    kill_seen = threading.Event()
    kill_gate = threading.Event()
    aborted_marker = "ABORTED_COMPACT_MARKER_0179"

    try:
        with owned_daemon(fx, force_exit=True) as sock2:
            with closing(LocalWs(sock2)) as ws2:
                # Persisted tid is notLoaded; session compact must reject without implicitly resuming.
                not_loaded = run_harnctl(fx, sock2, "session", "compact", "--thread", tid, with_trace=False, expect_ok=False)
                assert "not loaded" in not_loaded.stderr, not_loaded.stderr
                assert tid not in ws2.call("thread/loaded/list", {})["data"]

                # New thread on fresh daemon has zero compaction residue.
                fresh_tid = ws2.call("thread/start", {"cwd": str(fx.project), "model": fx.model})["thread"]["id"]
                gated.clear_requests()
                gated.queue_step("fresh-ok")
                ft = ws2.call(
                    "turn/start",
                    {"threadId": fresh_tid, "input": [{"type": "text", "text": "fresh check", "text_elements": []}]},
                )["turn"]["id"]
                assert ws2.wait_turn("turn/completed", fresh_tid, ft) == "completed"
                assert summary_marker not in json.dumps(gated.requests[-1]["body"]["input"])

                # Resumed tid retains its intended compacted summary.
                ws2.call("thread/resume", {"threadId": tid})
                gated.clear_requests()
                gated.queue_step("resumed-ok")
                rt = ws2.call(
                    "turn/start",
                    {"threadId": tid, "input": [{"type": "text", "text": "after-compact-check", "text_elements": []}]},
                )["turn"]["id"]
                assert ws2.wait_turn("turn/completed", tid, rt) == "completed"
                assert summary_marker in json.dumps(gated.requests[-1]["body"]["input"])

                # Seed another thread, start compaction, and SIGKILL the daemon mid-flight.
                aborted_tid = ws2.call("thread/start", {"cwd": str(fx.project), "model": fx.model})["thread"]["id"]
                gated.queue_step("seed-abort-ok")
                st = ws2.call(
                    "turn/start",
                    {"threadId": aborted_tid, "input": [{"type": "text", "text": "seed abort", "text_elements": []}]},
                )["turn"]["id"]
                assert ws2.wait_turn("turn/completed", aborted_tid, st) == "completed"

                gated.queue_step(aborted_marker, hold=kill_gate, on_request=kill_seen)
                run_harnctl(fx, sock2, "session", "compact", "--thread", aborted_tid, with_trace=False)
                assert kill_seen.wait(timeout=10.0)
    finally:
        kill_gate.set()

    # Phase 3: Fresh daemon after SIGKILL mid-compaction — aborted thread is idle on resume and no residue leaks.
    with owned_daemon(fx, force_exit=False) as sock3:
        with closing(LocalWs(sock3)) as ws3:
            assert aborted_tid not in ws3.call("thread/loaded/list", {})["data"]
            fresh2 = ws3.call("thread/start", {"cwd": str(fx.project), "model": fx.model})["thread"]["id"]
            gated.clear_requests()
            gated.queue_step("fresh2-ok")
            f2t = ws3.call(
                "turn/start",
                {"threadId": fresh2, "input": [{"type": "text", "text": "fresh2 check", "text_elements": []}]},
            )["turn"]["id"]
            assert ws3.wait_turn("turn/completed", fresh2, f2t) == "completed"
            assert aborted_marker not in json.dumps(gated.requests[-1]["body"]["input"])
            assert summary_marker not in json.dumps(gated.requests[-1]["body"]["input"])

            ws3.call("thread/resume", {"threadId": aborted_tid})
            wait_idle(ws3, aborted_tid)
            gated.clear_requests()
            gated.queue_step("aborted-resume-ok")
            art = ws3.call(
                "turn/start",
                {"threadId": aborted_tid, "input": [{"type": "text", "text": "after-sigkill-resume", "text_elements": []}]},
            )["turn"]["id"]
            assert ws3.wait_turn("turn/completed", aborted_tid, art) == "completed"
            assert aborted_marker not in json.dumps(gated.requests[-1]["body"]["input"])

    assert cfg.read_bytes() == original_cfg
    assert not (fx.codex_home / "auth.json").exists()
    assert not gated.unexpected, gated.unexpected
    assert not fx.server.unexpected_requests
