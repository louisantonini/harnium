"""Turn events and stream observation verify live events, unsubscription, and abrupt observer cleanup."""
MEMBERS = ["protocol.turn.events", "protocol.turn.events.stream"]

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
    """Loopback Responses SSE server that holds active turns open between response.created and completion."""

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

    def queue_step(self, text: str, *, started: threading.Event | None = None, hold: threading.Event | None = None):
        with self._lock:
            self._counter += 1
            n = self._counter
            self._plan.append({
                "events": fx_mod.text_response(text, response_id=f"resp_te_{n}", item_id=f"msg_te_{n}"),
                "started": started,
                "hold": hold,
            })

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
                    step = server._plan.pop(0) if server._plan else None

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
        self.call("initialize", {"clientInfo": {"name": "codex-te-cleanup", "version": "0.1.0"}})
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
    res = fx.run_cmd(
        [str(BINARY), "codex", *trace_flags, "app-server", *args, "--socket", str(sock)],
        timeout=20,
    )
    if expect_ok:
        assert res.returncode == 0, (args, res.returncode, res.stderr, res.stdout)
        return json.loads(res.stdout)
    assert res.returncode != 0 and not res.stdout, (args, res.returncode, res.stderr, res.stdout)
    return res


def spawn_observer(fx: fx_mod.CodexFixture, sock: Path, *args, with_trace: bool = True):
    trace_flags = TRACE if with_trace else []
    return subprocess.Popen(
        [str(BINARY), "codex", *trace_flags, "app-server", *args, "--socket", str(sock)],
        cwd=fx.project,
        env=fx.env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )


def terminate_child(proc: subprocess.Popen, sig: signal.Signals = signal.SIGTERM):
    if proc.poll() is None:
        proc.send_signal(sig)
    try:
        rc = proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout=5)
        raise AssertionError(f"observer pid={proc.pid} did not exit on {sig.name}")
    return rc


def run_plain_turn(ws: LocalWs, gated: GatedResponsesServer, thread_id: str, prompt: str, reply: str = "plain-ok"):
    gated.queue_step(reply)
    turn_id = ws.call(
        "turn/start",
        {"threadId": thread_id, "input": [{"type": "text", "text": prompt, "text_elements": []}]},
    )["turn"]["id"]
    assert ws.wait_turn("turn/completed", thread_id, turn_id) == "completed"
    return turn_id


with fx_mod.CodexFixture() as fx, GatedResponsesServer() as gated:
    cfg = fx.codex_home / "config.toml"
    cfg_text = cfg.read_text(encoding="utf-8")
    cfg_text = cfg_text.replace(json.dumps(fx.server.url + "/backend-api/"), json.dumps(gated.url + "/backend-api/"), 1)
    cfg_text = cfg_text.replace(json.dumps(fx.server.base_url), json.dumps(gated.base_url), 1)
    cfg_text += f'\n[projects.{json.dumps(str(fx.project))}]\ntrust_level = "trusted"\n'
    cfg.write_text(cfg_text, encoding="utf-8")
    original_cfg = cfg.read_bytes()

    for idx, forced in enumerate((False, True)):
        sig = signal.SIGKILL if forced else signal.SIGTERM
        with owned_daemon(fx, force_exit=forced) as sock:
            with closing(LocalWs(sock)) as ws:
                tid = ws.call("thread/start", {"cwd": str(fx.project), "model": fx.model})["thread"]["id"]
                peer = ws.call("thread/start", {"cwd": str(fx.project), "model": fx.model})["thread"]["id"]

                # 1. protocol.turn.events: observe live gated turn events, peer isolation, and clean unsubscribe.
                s1 = threading.Event()
                g1 = threading.Event()
                gated.queue_step(f"events-live-ok-{idx}", started=s1, hold=g1)
                t1 = ws.call(
                    "turn/start",
                    {"threadId": tid, "input": [{"type": "text", "text": f"events-probe-{idx}", "text_elements": []}]},
                )["turn"]["id"]
                assert s1.wait(timeout=10.0), "turn 1 did not reach loopback server"
                assert ws.wait_turn("turn/started", tid, t1) == "inProgress"

                obs_proc = spawn_observer(
                    fx, sock, "turn", "events",
                    "--thread", tid, "--turn", t1, "--until-turn-end", "--timeout-ms", "10000",
                    with_trace=True,
                )
                try:
                    time.sleep(0.4)
                    assert obs_proc.poll() is None, "turn events exited prematurely"
                    run_plain_turn(ws, gated, peer, f"peer-during-events-{idx}", reply=f"peer-ev-reply-{idx}")
                    g1.set()
                    out, err = obs_proc.communicate(timeout=15)
                    assert obs_proc.returncode == 0, err
                finally:
                    g1.set()
                    if obs_proc.poll() is None:
                        obs_proc.kill()
                        obs_proc.wait(timeout=5)

                ev_doc = json.loads(out)
                assert ev_doc["meta"] == {
                    "harness": "codex",
                    "namespace": "app-server",
                    "binding": "protocol.turn.events",
                    "implementation": "daemon",
                    "outcome": "observed",
                }, ev_doc["meta"]
                ev_res = ev_doc["result"]
                assert ev_res["thread_id"] == tid
                assert ev_res["turn_filter"] == t1
                assert ev_res["until_turn_end"] is True
                assert ev_res["stop_reason"] == "turn_completed"
                assert ev_res["initial_status"]["thread_status"] == "active"
                assert ev_res["subscription"] == {"method": "thread/resume", "exclude_turns": True, "unsubscribed": True}
                assert ev_res["observed_count"] == len(ev_res["events"]) >= 1
                assert all(e["thread_id"] == tid and e["turn_id"] == t1 for e in ev_res["events"]), ev_res["events"]
                assert any(
                    e["method"] == "turn/completed" and e["status"] == "completed"
                    for e in ev_res["events"]
                ), ev_res["events"]
                assert f"peer-ev-reply-{idx}" not in out
                assert ws.wait_turn("turn/completed", tid, t1) == "completed"

                # Bounded idle timeout unsubscribes cleanly without changing loaded threads (untraced).
                loaded_before = ws.call("thread/loaded/list", {})["data"]
                idle_res = run_harnctl(fx, sock, "turn", "events", "--thread", tid, "--timeout-ms", "150", with_trace=False)
                assert idle_res["result"]["stop_reason"] == "timeout"
                assert idle_res["result"]["subscription"]["unsubscribed"] is True
                assert ws.call("thread/loaded/list", {})["data"] == loaded_before

                # Abrupt observer termination on turn events (untraced).
                s1b = threading.Event()
                g1b = threading.Event()
                gated.queue_step(f"events-abort-ok-{idx}", started=s1b, hold=g1b)
                t1b = ws.call(
                    "turn/start",
                    {"threadId": tid, "input": [{"type": "text", "text": f"events-abort-{idx}", "text_elements": []}]},
                )["turn"]["id"]
                assert s1b.wait(timeout=10.0)
                assert ws.wait_turn("turn/started", tid, t1b) == "inProgress"
                ev_abort = spawn_observer(
                    fx, sock, "turn", "events",
                    "--thread", tid, "--turn", t1b, "--until-turn-end", "--timeout-ms", "10000",
                    with_trace=False,
                )
                try:
                    time.sleep(0.4)
                    assert ev_abort.poll() is None, "turn events exited before signal"
                    rc = terminate_child(ev_abort, sig)
                    assert rc != 0
                finally:
                    g1b.set()
                    if ev_abort.poll() is None:
                        ev_abort.kill()
                        ev_abort.wait(timeout=5)
                    for pipe in (ev_abort.stdout, ev_abort.stderr):
                        if pipe is not None and not pipe.closed:
                            pipe.close()
                assert ws.wait_turn("turn/completed", tid, t1b) == "completed"
                run_plain_turn(ws, gated, peer, f"peer-after-ev-abort-{idx}")

                # 2. protocol.turn.events.stream: live NDJSON events, peer isolation, terminal completion.
                s2 = threading.Event()
                g2 = threading.Event()
                gated.queue_step(f"stream-live-ok-{idx}", started=s2, hold=g2)
                t2 = ws.call(
                    "turn/start",
                    {"threadId": tid, "input": [{"type": "text", "text": f"stream-probe-{idx}", "text_elements": []}]},
                )["turn"]["id"]
                assert s2.wait(timeout=10.0), "turn 2 did not reach loopback server"
                assert ws.wait_turn("turn/started", tid, t2) == "inProgress"

                stream_proc = spawn_observer(
                    fx, sock, "turn", "events", "stream",
                    "--thread", tid, "--turn", t2, "--timeout-ms", "10000",
                    with_trace=True,
                )
                try:
                    time.sleep(0.4)
                    assert stream_proc.poll() is None, "turn events stream exited prematurely"
                    run_plain_turn(ws, gated, peer, f"peer-during-stream-{idx}", reply=f"peer-st-reply-{idx}")
                    g2.set()
                    out, err = stream_proc.communicate(timeout=15)
                    assert stream_proc.returncode == 0, err
                finally:
                    g2.set()
                    if stream_proc.poll() is None:
                        stream_proc.kill()
                        stream_proc.wait(timeout=5)

                records = [json.loads(line) for line in out.strip().splitlines() if line.strip()]
                assert len(records) >= 1
                expected_meta = {
                    "harness": "codex",
                    "namespace": "app-server",
                    "binding": "protocol.turn.events.stream",
                    "implementation": "daemon",
                    "outcome": "observed",
                }
                assert all(r["meta"] == expected_meta for r in records), records
                items = [r["result"] for r in records]
                assert all(e["thread_id"] == tid and e["turn_id"] == t2 for e in items), items
                assert [e["seq"] for e in items] == list(range(1, len(items) + 1)), items
                assert any(e["method"] == "turn/completed" and e["status"] == "completed" for e in items), items
                assert f"peer-st-reply-{idx}" not in out
                assert ws.wait_turn("turn/completed", tid, t2) == "completed"

                # 3a. Abrupt SIGTERM / SIGKILL of streaming observer (untraced).
                s3 = threading.Event()
                g3 = threading.Event()
                gated.queue_step(f"stream-sig-abort-{idx}", started=s3, hold=g3)
                t3 = ws.call(
                    "turn/start",
                    {"threadId": tid, "input": [{"type": "text", "text": f"stream-sig-{idx}", "text_elements": []}]},
                )["turn"]["id"]
                assert s3.wait(timeout=10.0)
                assert ws.wait_turn("turn/started", tid, t3) == "inProgress"

                st_abort = spawn_observer(
                    fx, sock, "turn", "events", "stream",
                    "--thread", tid, "--turn", t3, "--timeout-ms", "10000",
                    with_trace=False,
                )
                try:
                    time.sleep(0.4)
                    assert st_abort.poll() is None, "stream observer exited before signal"
                    rc = terminate_child(st_abort, sig)
                    assert rc != 0
                finally:
                    g3.set()
                    if st_abort.poll() is None:
                        st_abort.kill()
                        st_abort.wait(timeout=5)
                    for pipe in (st_abort.stdout, st_abort.stderr):
                        if pipe is not None and not pipe.closed:
                            pipe.close()
                assert ws.wait_turn("turn/completed", tid, t3) == "completed"
                run_plain_turn(ws, gated, peer, f"peer-after-st-sig-{idx}")

                # 3b. Stdout pipe disconnect of streaming observer triggers clean unsubscribe & exit (untraced).
                s4 = threading.Event()
                g4 = threading.Event()
                gated.queue_step(f"stream-pipe-abort-{idx}", started=s4, hold=g4)
                t4 = ws.call(
                    "turn/start",
                    {"threadId": tid, "input": [{"type": "text", "text": f"stream-pipe-{idx}", "text_elements": []}]},
                )["turn"]["id"]
                assert s4.wait(timeout=10.0)
                assert ws.wait_turn("turn/started", tid, t4) == "inProgress"

                st_pipe = spawn_observer(
                    fx, sock, "turn", "events", "stream",
                    "--thread", tid, "--turn", t4, "--timeout-ms", "10000",
                    with_trace=False,
                )
                try:
                    time.sleep(0.4)
                    assert st_pipe.poll() is None, "stream observer exited before stdout close"
                    st_pipe.stdout.close()
                    rc = st_pipe.wait(timeout=5)
                    assert rc != 0, f"expected non-zero exit after stdout disconnect, got {rc}"
                finally:
                    g4.set()
                    if st_pipe.poll() is None:
                        st_pipe.kill()
                        st_pipe.wait(timeout=5)
                    for pipe in (st_pipe.stdout, st_pipe.stderr):
                        if pipe is not None and not pipe.closed:
                            pipe.close()
                assert ws.wait_turn("turn/completed", tid, t4) == "completed"
                run_plain_turn(ws, gated, peer, f"peer-after-st-pipe-{idx}")
                run_plain_turn(ws, gated, tid, f"tid-after-st-pipe-{idx}")

        # Stopped socket and missing socket must fail closed without auto-starting a daemon.
        run_harnctl(fx, sock, "turn", "events", "--thread", tid, "--timeout-ms", "100", with_trace=False, expect_ok=False)
        missing_sock = fx.root / f"missing_te_{idx}.sock"
        run_harnctl(fx, missing_sock, "turn", "events", "--thread", tid, "--timeout-ms", "100", with_trace=False, expect_ok=False)
        assert not missing_sock.exists() and not missing_sock.is_symlink()

        # 4. Fresh daemon restart: clean state, zero lingering subscriptions.
        with owned_daemon(fx, force_exit=False) as fresh_sock:
            with closing(LocalWs(fresh_sock)) as fresh_ws:
                assert tid not in fresh_ws.call("thread/loaded/list", {})["data"]
                fresh_tid = fresh_ws.call("thread/start", {"cwd": str(fx.project), "model": fx.model})["thread"]["id"]
                run_plain_turn(fresh_ws, gated, fresh_tid, f"fresh-turn-{idx}")
                assert cfg.read_bytes() == original_cfg
                assert not (fx.codex_home / "auth.json").exists()
                assert not gated.unexpected, gated.unexpected
                assert not fx.server.unexpected_requests

    if TRACE_ARG is not None:
        records = [json.loads(line) for line in TRACE_ARG.read_text(encoding="utf-8").splitlines() if line.strip()]
        bindings = {(r["binding"], r["outcome"]) for r in records}
        assert bindings == {
            ("protocol.turn.events", "observed"),
            ("protocol.turn.events.stream", "streamed"),
        }, records
