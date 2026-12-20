"""Turn steer and interrupt verify positive outcomes, peer isolation, client termination cleanup, and daemon restarts."""
MEMBERS = ["protocol.turn.interrupt", "protocol.turn.steer"]

import base64
from contextlib import closing, contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import signal
import socket
import struct
import subprocess
import sys
import threading
import time

sys.dont_write_bytecode = True
REPO_ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO_ROOT / "conformance" / "codex"))
import codex_fixture as fx_mod

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE_ARG = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None
TRACE = [f"--trace={TRACE_ARG}"] if TRACE_ARG is not None else []


class GatedResponsesServer:
    """Loopback Responses SSE server that can hold specific turns open until released."""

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

    def queue_step(
        self,
        text: str,
        *,
        match_prompt: str | None = None,
        started: threading.Event | None = None,
        hold: threading.Event | None = None,
    ):
        with self._lock:
            self._counter += 1
            n = self._counter
            self._plan.append({
                "match_prompt": match_prompt,
                "events": fx_mod.text_response(text, response_id=f"resp_tc_{n}", item_id=f"msg_tc_{n}"),
                "started": started,
                "hold": hold,
            })

    def _pop_step(self, captured: fx_mod.CapturedRequest):
        user_texts = captured.input_texts(role="user")
        for i, step in enumerate(self._plan):
            token = step["match_prompt"]
            if token is not None and any(token in t for t in user_texts):
                return self._plan.pop(i)
        for i, step in enumerate(self._plan):
            if step["match_prompt"] is None:
                return self._plan.pop(i)
        return None

    def clear_requests(self):
        with self._lock:
            self.requests.clear()

    def __enter__(self):
        server = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def do_POST(self):
                if self.path not in ("/v1/responses", "/responses"):
                    with server._lock:
                        server.unexpected.append((self.command, self.path))
                    self.send_response(404)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return

                raw = fx_mod._read_request_body(self)
                body = json.loads(raw.decode("utf-8")) if raw else None
                headers = {k.lower(): v for k, v in self.headers.items()}
                captured = fx_mod.CapturedRequest("POST", self.path, headers, raw, body)
                with server._lock:
                    server.requests.append(captured)
                    server._counter += 1
                    n = server._counter
                    step = server._pop_step(captured)

                if step is None:
                    events = fx_mod.text_response("fallback-ok", response_id=f"resp_fb_{n}", item_id=f"msg_fb_{n}")
                    started = None
                    hold = None
                else:
                    events = step["events"]
                    started = step["started"]
                    hold = step["hold"]

                if hold is not None:
                    first_chunk = fx_mod.encode_sse(events[:2])
                    rest_chunk = fx_mod.encode_sse(events[2:])
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Cache-Control", "no-cache")
                    self.send_header("Connection", "close")
                    self.end_headers()
                    try:
                        self.wfile.write(first_chunk)
                        self.wfile.flush()
                        if started is not None:
                            started.set()
                        hold.wait(timeout=15.0)
                        self.wfile.write(rest_chunk)
                        self.wfile.flush()
                    except (BrokenPipeError, ConnectionResetError, OSError):
                        if started is not None:
                            started.set()
                    return

                payload = fx_mod.encode_sse(events)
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
    """Minimal RFC6455 client over AF_UNIX to drive threads on the owned daemon."""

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
        self.call("initialize", {"clientInfo": {"name": "codex-tc-cleanup", "version": "0.1.0"}})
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

    def wait_turn(self, method: str, thread_id: str, turn_id: str, timeout: float = 10.0) -> str:
        deadline = time.monotonic() + timeout
        while True:
            for idx, notif in enumerate(self._notifications):
                if notif.get("method") == method:
                    params = notif.get("params") or {}
                    turn = params.get("turn") or {}
                    if params.get("threadId") == thread_id and turn.get("id") == turn_id:
                        self._notifications.pop(idx)
                        return turn.get("status")
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError(f"timed out waiting for {method} on {thread_id}/{turn_id}")
            self._sock.settimeout(min(remaining, 1.0))
            try:
                msg = self._recv()
            except socket.timeout:
                continue
            if "method" in msg and "id" not in msg:
                self._notifications.append(msg)

    def close(self):
        self._sock.close()


@contextmanager
def delayed_reply_relay(target_sock: Path, relay_sock: Path):
    """Transparent AF_UNIX relay that forwards initialize then holds the next server WS frame."""
    reply_held = threading.Event()
    release = threading.Event()
    stop = threading.Event()
    srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    srv.bind(str(relay_sock))
    srv.listen(4)
    srv.settimeout(0.5)

    def pump_c2s(c: socket.socket, s: socket.socket):
        try:
            while not stop.is_set():
                data = c.recv(4096)
                if not data:
                    break
                s.sendall(data)
        except OSError:
            pass

    def pump_s2c(c: socket.socket, s: socket.socket):
        try:
            buf = b""
            while b"\r\n\r\n" not in buf:
                chunk = s.recv(4096)
                if not chunk:
                    return
                buf += chunk
            idx = buf.index(b"\r\n\r\n") + 4
            c.sendall(buf[:idx])
            pending = buf[idx:]
            frames = 0

            def take(n: int) -> bytes:
                nonlocal pending
                while len(pending) < n:
                    chunk = s.recv(4096)
                    if not chunk:
                        return b""
                    pending += chunk
                out, pending = pending[:n], pending[n:]
                return out

            while not stop.is_set():
                hdr = take(2)
                if len(hdr) < 2:
                    break
                b0, b1 = hdr
                length = b1 & 0x7F
                ext = b""
                if length == 126:
                    ext = take(2)
                    if len(ext) < 2:
                        break
                    length = struct.unpack("!H", ext)[0]
                elif length == 127:
                    ext = take(8)
                    if len(ext) < 8:
                        break
                    length = struct.unpack("!Q", ext)[0]
                mask = take(4) if (b1 & 0x80) else b""
                payload = take(length) if length else b""
                if len(payload) < length:
                    break
                frame = hdr + ext + mask + payload
                frames += 1
                if frames >= 2:
                    reply_held.set()
                    release.wait(timeout=10.0)
                    if stop.is_set():
                        break
                c.sendall(frame)
        except OSError:
            pass

    def serve():
        while not stop.is_set():
            try:
                client_sock, _ = srv.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            upstream = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            upstream.connect(str(target_sock))
            t1 = threading.Thread(target=pump_c2s, args=(client_sock, upstream), daemon=True)
            t2 = threading.Thread(target=pump_s2c, args=(client_sock, upstream), daemon=True)
            t1.start()
            t2.start()
            t1.join(timeout=12)
            t2.join(timeout=12)
            for sk in (client_sock, upstream):
                try:
                    sk.close()
                except OSError:
                    pass

    thread = threading.Thread(target=serve, daemon=True)
    thread.start()
    try:
        yield relay_sock, reply_held, release
    finally:
        stop.set()
        release.set()
        try:
            srv.close()
        except OSError:
            pass
        thread.join(timeout=5)
        try:
            relay_sock.unlink(missing_ok=True)
        except OSError:
            pass


_DAEMON_SEQ = 0


@contextmanager
def owned_daemon(fx: fx_mod.CodexFixture, *, force_exit: bool = False):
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


def run_harnctl(fx: fx_mod.CodexFixture, sock: Path, *args, with_trace: bool = True, expect_ok: bool = True):
    trace_flags = TRACE if with_trace else []
    arg_list = list(args)
    if "--" in arg_list:
        sep = arg_list.index("--")
        cmd_args = [*arg_list[:sep], "--socket", str(sock), *arg_list[sep:]]
    else:
        cmd_args = [*arg_list, "--socket", str(sock)]
    res = fx.run_cmd(
        [str(BINARY), "codex", *trace_flags, "app-server", *cmd_args],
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


def run_plain_turn(ws: LocalWs, gated: GatedResponsesServer, thread_id: str, prompt: str, reply: str = "plain-ok"):
    gated.queue_step(reply)
    turn_id = ws.call(
        "turn/start",
        {"threadId": thread_id, "input": [{"type": "text", "text": prompt, "text_elements": []}]},
    )["turn"]["id"]
    assert ws.wait_turn("turn/completed", thread_id, turn_id) == "completed"
    return turn_id


def terminate_child(proc: subprocess.Popen, sig: signal.Signals):
    if proc.poll() is None:
        proc.send_signal(sig)
    try:
        rc = proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout=5)
        raise AssertionError(f"child pid={proc.pid} did not exit on {sig.name}")
    assert rc != 0, f"expected non-zero exit on {sig.name}, got {rc}"


with fx_mod.CodexFixture() as fx, GatedResponsesServer() as gated:
    cfg = fx.codex_home / "config.toml"
    cfg_text = cfg.read_text(encoding="utf-8")
    cfg_text = cfg_text.replace(json.dumps(fx.server.url + "/backend-api/"), json.dumps(gated.url + "/backend-api/"), 1)
    cfg_text = cfg_text.replace(json.dumps(fx.server.base_url), json.dumps(gated.base_url), 1)
    cfg_text += f'\n[projects.{json.dumps(str(fx.project))}]\ntrust_level = "trusted"\n'
    cfg.write_text(cfg_text, encoding="utf-8")
    original_cfg = cfg.read_bytes()

    steer_token = "CLEANUP_STEER_DELIVERY_0179"
    abort_steer_token = "CLEANUP_ABORT_STEER_0179"

    for idx, forced in enumerate((False, True)):
        sig = signal.SIGKILL if forced else signal.SIGTERM
        with owned_daemon(fx, force_exit=forced) as sock:
            with closing(LocalWs(sock)) as ws:
                tid = ws.call("thread/start", {"cwd": str(fx.project), "model": fx.model})["thread"]["id"]
                peer = ws.call("thread/start", {"cwd": str(fx.project), "model": fx.model})["thread"]["id"]

                # 1. protocol.turn.steer: positive server delivery, concurrent peer isolation, no leakage.
                steer_started = threading.Event()
                steer_gate = threading.Event()
                try:
                    gated.clear_requests()
                    gated.queue_step("steer-initial-ok", match_prompt=f"hold-steer-{idx}", started=steer_started, hold=steer_gate)
                    t1 = ws.call(
                        "turn/start",
                        {"threadId": tid, "input": [{"type": "text", "text": f"hold-steer-{idx}", "text_elements": []}]},
                    )["turn"]["id"]
                    assert steer_started.wait(timeout=10.0), "turn 1 did not reach loopback server"
                    assert ws.wait_turn("turn/started", tid, t1) == "inProgress"

                    steer_res = run_harnctl(
                        fx, sock, "turn", "steer",
                        "--thread", tid, "--turn", t1, "--", steer_token,
                        with_trace=True,
                    )
                    assert steer_res["meta"] == {
                        "harness": "codex",
                        "namespace": "app-server",
                        "binding": "protocol.turn.steer",
                        "implementation": "daemon",
                        "outcome": "dispatched",
                    }, steer_res["meta"]
                    assert steer_res["result"]["thread_id"] == tid
                    assert steer_res["result"]["turn_id"] == t1

                    # Peer thread runs concurrently while t1 is held steered without receiving steer_token.
                    gated.queue_step("peer-concurrent-ok", match_prompt=f"peer-concurrent-{idx}")
                    pt1 = ws.call(
                        "turn/start",
                        {"threadId": peer, "input": [{"type": "text", "text": f"peer-concurrent-{idx}", "text_elements": []}]},
                    )["turn"]["id"]
                    assert ws.wait_turn("turn/completed", peer, pt1) == "completed"
                    peer_req = next(
                        r for r in gated.requests
                        if any(f"peer-concurrent-{idx}" in t for t in r.input_texts(role="user"))
                    )
                    assert steer_token not in json.dumps(peer_req.body), peer_req.body

                    steer_gate.set()
                    assert ws.wait_turn("turn/completed", tid, t1) == "completed"
                    assert any(
                        steer_token in t
                        for r in gated.requests
                        for t in r.input_texts(role="user")
                    ), [r.input_texts(role="user") for r in gated.requests]
                finally:
                    steer_gate.set()

                # 2. protocol.turn.interrupt: interrupted status observed before gate release, peer stays clean.
                int_started = threading.Event()
                int_gate = threading.Event()
                try:
                    gated.clear_requests()
                    gated.queue_step("interrupt-held-ok", match_prompt=f"hold-interrupt-{idx}", started=int_started, hold=int_gate)
                    t2 = ws.call(
                        "turn/start",
                        {"threadId": tid, "input": [{"type": "text", "text": f"hold-interrupt-{idx}", "text_elements": []}]},
                    )["turn"]["id"]
                    assert int_started.wait(timeout=10.0), "turn 2 did not reach loopback server"
                    assert ws.wait_turn("turn/started", tid, t2) == "inProgress"

                    int_res = run_harnctl(
                        fx, sock, "turn", "interrupt",
                        "--thread", tid, "--turn", t2,
                        with_trace=True,
                    )
                    assert int_res["meta"] == {
                        "harness": "codex",
                        "namespace": "app-server",
                        "binding": "protocol.turn.interrupt",
                        "implementation": "daemon",
                        "outcome": "confirmed",
                    }, int_res["meta"]
                    assert int_res["result"]["thread_id"] == tid
                    assert int_res["result"]["turn_id"] == t2
                    assert int_res["result"]["terminal_status"] == "interrupted"

                    # Interrupted turn completes with status "interrupted" BEFORE releasing int_gate.
                    assert ws.wait_turn("turn/completed", tid, t2) == "interrupted"
                    wait_idle(ws, tid)
                finally:
                    int_gate.set()

                # Peer and target both run clean turns after interrupt with zero steer leakage.
                gated.clear_requests()
                run_plain_turn(ws, gated, peer, f"peer-after-int-{idx}")
                assert steer_token not in json.dumps(gated.requests[-1].body)
                run_plain_turn(ws, gated, tid, f"tid-after-int-{idx}")

                # 3. Abrupt harnctl client termination (SIGTERM / SIGKILL) mid-RPC leaves daemon & peers healthy.
                relay_sock = fx.root / f"relay_{idx}.sock"
                with delayed_reply_relay(sock, relay_sock) as (rsock, reply_held, release):
                    # 3a. Interrupted client during turn steer (untraced).
                    ab_steer_started = threading.Event()
                    ab_steer_gate = threading.Event()
                    steer_proc = None
                    try:
                        gated.queue_step("abort-steer-held", match_prompt=f"abort-steer-{idx}", started=ab_steer_started, hold=ab_steer_gate)
                        t3 = ws.call(
                            "turn/start",
                            {"threadId": tid, "input": [{"type": "text", "text": f"abort-steer-{idx}", "text_elements": []}]},
                        )["turn"]["id"]
                        assert ab_steer_started.wait(timeout=10.0)
                        assert ws.wait_turn("turn/started", tid, t3) == "inProgress"

                        steer_proc = subprocess.Popen(
                            [str(BINARY), "codex", "app-server", "turn", "steer",
                             "--socket", str(rsock), "--thread", tid, "--turn", t3, "--", abort_steer_token],
                            cwd=fx.project,
                            env=fx.env,
                            stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE,
                            text=True,
                        )
                        assert reply_held.wait(timeout=10.0), "turn steer client never reached RPC reply stage"
                        assert steer_proc.poll() is None, "turn steer client exited before signal"
                        terminate_child(steer_proc, sig)
                    finally:
                        release.set()
                        ab_steer_gate.set()
                        if steer_proc is not None:
                            if steer_proc.poll() is None:
                                steer_proc.kill()
                                steer_proc.wait(timeout=5)
                            for pipe in (steer_proc.stdout, steer_proc.stderr):
                                if pipe is not None and not pipe.closed:
                                    pipe.close()
                    assert ws.wait_turn("turn/completed", tid, t3) == "completed"
                    wait_idle(ws, tid)
                    gated.clear_requests()
                    run_plain_turn(ws, gated, peer, f"peer-after-abort-steer-{idx}")
                    assert abort_steer_token not in json.dumps(gated.requests[-1].body)

                    # 3b. Interrupted client during turn interrupt (untraced).
                    reply_held.clear()
                    release.clear()
                    ab_int_started = threading.Event()
                    ab_int_gate = threading.Event()
                    int_proc = None
                    try:
                        gated.queue_step("abort-int-held", match_prompt=f"abort-int-{idx}", started=ab_int_started, hold=ab_int_gate)
                        t4 = ws.call(
                            "turn/start",
                            {"threadId": tid, "input": [{"type": "text", "text": f"abort-int-{idx}", "text_elements": []}]},
                        )["turn"]["id"]
                        assert ab_int_started.wait(timeout=10.0)
                        assert ws.wait_turn("turn/started", tid, t4) == "inProgress"

                        int_proc = subprocess.Popen(
                            [str(BINARY), "codex", "app-server", "turn", "interrupt",
                             "--socket", str(rsock), "--thread", tid, "--turn", t4],
                            cwd=fx.project,
                            env=fx.env,
                            stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE,
                            text=True,
                        )
                        assert reply_held.wait(timeout=10.0), "turn interrupt client never reached RPC reply stage"
                        assert int_proc.poll() is None, "turn interrupt client exited before signal"
                        terminate_child(int_proc, sig)
                    finally:
                        release.set()
                        ab_int_gate.set()
                        if int_proc is not None:
                            if int_proc.poll() is None:
                                int_proc.kill()
                                int_proc.wait(timeout=5)
                            for pipe in (int_proc.stdout, int_proc.stderr):
                                if pipe is not None and not pipe.closed:
                                    pipe.close()
                    term_status = ws.wait_turn("turn/completed", tid, t4)
                    assert term_status in ("interrupted", "completed"), term_status
                    wait_idle(ws, tid)
                    run_plain_turn(ws, gated, peer, f"peer-after-abort-int-{idx}")
                    run_plain_turn(ws, gated, tid, f"tid-after-abort-int-{idx}")

        # Stopped socket and missing socket must fail closed without auto-starting a daemon.
        run_harnctl(fx, sock, "turn", "interrupt", "--thread", tid, "--turn", t2, with_trace=False, expect_ok=False)
        missing_sock = fx.root / f"missing_tc_{idx}.sock"
        run_harnctl(fx, missing_sock, "turn", "interrupt", "--thread", tid, "--turn", t2, with_trace=False, expect_ok=False)
        assert not missing_sock.exists() and not missing_sock.is_symlink()

        # 4. Fresh daemon restart: no lingering state or steer leakage across restarts.
        with owned_daemon(fx, force_exit=False) as fresh_sock:
            with closing(LocalWs(fresh_sock)) as fresh_ws:
                assert tid not in fresh_ws.call("thread/loaded/list", {})["data"]
                fresh_tid = fresh_ws.call("thread/start", {"cwd": str(fx.project), "model": fx.model})["thread"]["id"]
                gated.clear_requests()
                run_plain_turn(fresh_ws, gated, fresh_tid, f"fresh-turn-{idx}")
                fresh_body = json.dumps(gated.requests[-1].body)
                assert steer_token not in fresh_body
                assert abort_steer_token not in fresh_body
                assert cfg.read_bytes() == original_cfg
                assert not (fx.codex_home / "auth.json").exists()
                assert not gated.unexpected, gated.unexpected
                assert not fx.server.unexpected_requests

    if TRACE_ARG is not None:
        records = [json.loads(line) for line in TRACE_ARG.read_text(encoding="utf-8").splitlines() if line.strip()]
        bindings = {(r["binding"], r["outcome"]) for r in records}
        assert bindings == {
            ("protocol.turn.steer", "dispatched"),
            ("protocol.turn.interrupt", "confirmed"),
        }, records
