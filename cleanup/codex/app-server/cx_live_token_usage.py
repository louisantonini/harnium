"""Observing thread token usage events leaves no residue across observer disconnects, peers, or daemon restarts."""
MEMBERS = ["session.event.thread.token_usage.updated"]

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
import tempfile
import threading
import time

import codex_fixture as fx_mod

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE = [f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else []


def usage_response(text: str, *, response_id: str, item_id: str, input_tokens: int, output_tokens: int):
    return [
        fx_mod.ev_response_created(response_id),
        fx_mod.ev_message_item_added(item_id, ""),
        fx_mod.ev_output_text_delta(text),
        fx_mod.ev_assistant_message(text, item_id),
        fx_mod.ev_completed(response_id, input_tokens=input_tokens, output_tokens=output_tokens),
    ]


class GatedResponsesServer:
    """Loopback Responses SSE server supporting held active turns and per-turn token counts."""

    def __init__(self):
        self._lock = threading.Lock()
        self._plan = []
        self.requests = []
        self.unexpected = []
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

    def queue_step(self, events, *, started=None, hold=None):
        with self._lock:
            self._plan.append({"events": list(events), "started": started, "hold": hold})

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
                    step = server._plan.pop(0) if server._plan else None

                if step is None:
                    events = fx_mod.text_response("fallback-ok")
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
        self.call("initialize", {"clientInfo": {"name": "codex-tu-cleanup", "version": "0.1.0"}})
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

    def wait_for_turn_event(self, method: str, thread_id: str, turn_id: str, timeout: float = 10.0) -> str:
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
def owned_daemon(root: Path, proj: Path, env: dict, *, force_exit: bool = False):
    global _DAEMON_SEQ
    _DAEMON_SEQ += 1
    sock = root / f"d{_DAEMON_SEQ}.sock"
    err_log = root / "tmp" / f"d{_DAEMON_SEQ}.stderr"
    with err_log.open("wb") as stderr_f:
        proc = subprocess.Popen(
            ["codex", "app-server", "--listen", f"unix://{sock}"],
            cwd=proj,
            env=env,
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


def run_harnctl(proj: Path, env: dict, sock: Path, *args, with_trace: bool = True, expect_ok: bool = True):
    trace_flags = TRACE if with_trace else []
    res = subprocess.run(
        [str(BINARY), "codex", *trace_flags, "app-server", *args, "--socket", str(sock)],
        cwd=proj,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        timeout=20,
        text=True,
    )
    if expect_ok:
        assert res.returncode == 0, (args, res.returncode, res.stderr, res.stdout)
        return json.loads(res.stdout)
    assert res.returncode != 0 and not res.stdout, (args, res.returncode, res.stderr, res.stdout)
    return res


def spawn_token_usage(proj: Path, env: dict, sock: Path, thread_id: str, turn_id: str, *, with_trace: bool = True):
    trace_flags = TRACE if with_trace else []
    return subprocess.Popen(
        [
            str(BINARY), "codex", *trace_flags, "app-server", "session", "token-usage",
            "--socket", str(sock), "--thread", thread_id, "--turn", turn_id,
            "--until-turn-end", "--limit", "64", "--timeout-ms", "10000",
        ],
        cwd=proj,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )


def terminate_child(proc: subprocess.Popen):
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=5)


with GatedResponsesServer() as server, tempfile.TemporaryDirectory(prefix="cxtu-") as tmp:
    root = Path(tmp).resolve()
    home = root / "home"
    codex_home = root / "codex_home"
    proj = root / "proj"
    sock_dir = root / "sock"
    tmpdir = root / "tmp"
    for p in (home, codex_home, proj, sock_dir, tmpdir):
        p.mkdir(mode=0o700)

    cfg = codex_home / "config.toml"
    cfg.write_text(
        f"""
model_provider = "local_mock"
model = "{fx_mod.DEFAULT_MODEL}"
approval_policy = "never"
check_for_update_on_startup = false
cli_auth_credentials_store = "ephemeral"
chatgpt_base_url = "{server.url}/backend-api"

[features]
plugins = false

[analytics]
enabled = false

[feedback]
enabled = false

[otel]
exporter = "none"
trace_exporter = "none"
metrics_exporter = "none"

[model_providers.local_mock]
name = "Local Fake Responses"
base_url = "{server.base_url}"
wire_api = "responses"
requires_openai_auth = false
supports_websockets = false
request_max_retries = 0
stream_max_retries = 0

[projects."{proj}"]
trust_level = "trusted"
""",
        encoding="utf-8",
    )
    original_cfg = cfg.read_bytes()

    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        TMPDIR=str(tmpdir),
        CODEX_HOME=str(codex_home),
        CODEX_SQLITE_HOME=str(codex_home),
        HTTP_PROXY="http://127.0.0.1:1",
        HTTPS_PROXY="http://127.0.0.1:1",
        ALL_PROXY="http://127.0.0.1:1",
        NO_PROXY="127.0.0.1,localhost",
        http_proxy="http://127.0.0.1:1",
        https_proxy="http://127.0.0.1:1",
        all_proxy="http://127.0.0.1:1",
        no_proxy="127.0.0.1,localhost",
    )

    for idx, forced in enumerate((False, True)):
        with owned_daemon(root, proj, env, force_exit=forced) as sock:
            with closing(LocalWs(sock)) as ws:
                tid = ws.call("thread/start", {"cwd": str(proj), "ephemeral": False})["thread"]["id"]
                peer = ws.call("thread/start", {"cwd": str(proj), "ephemeral": False})["thread"]["id"]

                # Missing socket fails closed and creates no socket file.
                missing = sock_dir / "nonexistent.sock"
                run_harnctl(proj, env, missing, "session", "token-usage", "--thread", tid, with_trace=False, expect_ok=False)
                assert not missing.exists() and not missing.is_symlink()

                # 1. Live token-usage observation on gated active turn + concurrent peer turn isolation.
                started1 = threading.Event()
                gate1 = threading.Event()
                server.queue_step(
                    usage_response("tu-ok-1", response_id=f"r_tu_{idx}_1", item_id=f"m_tu_{idx}_1", input_tokens=17, output_tokens=5),
                    started=started1,
                    hold=gate1,
                )
                turn1 = ws.call("turn/start", {"threadId": tid, "input": [{"type": "text", "text": "observe tu", "text_elements": []}]})["turn"]["id"]
                assert started1.wait(timeout=10.0), "gated turn did not reach local Responses server"
                assert ws.wait_for_turn_event("turn/started", tid, turn1, timeout=10.0) == "inProgress"

                obs_proc = spawn_token_usage(proj, env, sock, tid, turn1, with_trace=True)
                try:
                    time.sleep(0.4)
                    assert obs_proc.poll() is None, "token-usage exited prematurely"

                    # Run a concurrent turn on peer with distinct token counts while tid is being observed.
                    server.queue_step(
                        usage_response("peer-ok", response_id=f"r_peer_{idx}_1", item_id=f"m_peer_{idx}_1", input_tokens=31, output_tokens=7)
                    )
                    pt1 = ws.call("turn/start", {"threadId": peer, "input": [{"type": "text", "text": "peer tu", "text_elements": []}]})["turn"]["id"]
                    assert ws.wait_for_turn_event("turn/completed", peer, pt1, timeout=10.0) == "completed"

                    gate1.set()
                    out, err = obs_proc.communicate(timeout=15)
                    assert obs_proc.returncode == 0, err
                finally:
                    gate1.set()
                    terminate_child(obs_proc)

                env_json = json.loads(out)
                assert env_json["meta"] == {
                    "harness": "codex",
                    "namespace": "app-server",
                    "binding": "session.event.thread.token_usage.updated",
                    "implementation": "daemon",
                    "outcome": "observed",
                }, env_json["meta"]
                res = env_json["result"]
                assert res["thread_id"] == tid
                assert res["turn_filter"] == turn1
                assert res["stop_reason"] == "turn_completed"
                assert res["initial_status"]["thread_status"] == "active"
                assert res["subscription"] == {"method": "thread/resume", "exclude_turns": True, "unsubscribed": True}
                assert len(res["updates"]) >= 1
                assert all(u["thread_id"] == tid and u["turn_id"] == turn1 for u in res["updates"])
                assert res["latest"]["last"]["input_tokens"] == 17
                assert res["latest"]["last"]["output_tokens"] == 5
                assert ws.wait_for_turn_event("turn/completed", tid, turn1, timeout=10.0) == "completed"

                # 2. Abrupt observer disconnect (SIGTERM mid-turn) leaves target & peer threads healthy.
                started2 = threading.Event()
                gate2 = threading.Event()
                server.queue_step(
                    usage_response("tu-ok-2", response_id=f"r_tu_{idx}_2", item_id=f"m_tu_{idx}_2", input_tokens=13, output_tokens=4),
                    started=started2,
                    hold=gate2,
                )
                turn2 = ws.call("turn/start", {"threadId": tid, "input": [{"type": "text", "text": "disconnect probe", "text_elements": []}]})["turn"]["id"]
                assert started2.wait(timeout=10.0)
                assert ws.wait_for_turn_event("turn/started", tid, turn2, timeout=10.0) == "inProgress"

                obs_abort = spawn_token_usage(proj, env, sock, tid, turn2, with_trace=False)
                try:
                    time.sleep(0.4)
                    assert obs_abort.poll() is None, "observer exited before termination check"
                    terminate_child(obs_abort)
                finally:
                    gate2.set()
                    terminate_child(obs_abort)

                assert ws.wait_for_turn_event("turn/completed", tid, turn2, timeout=10.0) == "completed"
                server.queue_step(
                    usage_response("peer-after-kill", response_id=f"r_peer_{idx}_2", item_id=f"m_peer_{idx}_2", input_tokens=19, output_tokens=2)
                )
                pt2 = ws.call("turn/start", {"threadId": peer, "input": [{"type": "text", "text": "peer after disconnect", "text_elements": []}]})["turn"]["id"]
                assert ws.wait_for_turn_event("turn/completed", peer, pt2, timeout=10.0) == "completed"

                # Bounded idle check unsubscribes cleanly and leaves loaded thread list intact.
                before_loaded = ws.call("thread/loaded/list", {})["data"]
                idle_res = run_harnctl(proj, env, sock, "session", "token-usage", "--thread", tid, "--timeout-ms", "150", with_trace=False)
                assert idle_res["result"]["stop_reason"] == "timeout"
                assert idle_res["result"]["subscription"]["unsubscribed"] is True
                assert ws.call("thread/loaded/list", {})["data"] == before_loaded

        # 3. Fresh daemon on same CODEX_HOME: clean config, no lingering subscriptions or stale token totals.
        with owned_daemon(root, proj, env, force_exit=False) as fresh_sock:
            with closing(LocalWs(fresh_sock)) as fresh_ws:
                fresh_tid = fresh_ws.call("thread/start", {"cwd": str(proj), "ephemeral": False})["thread"]["id"]
                started_f = threading.Event()
                gate_f = threading.Event()
                server.queue_step(
                    usage_response("fresh-tu-ok", response_id=f"r_fr_{idx}", item_id=f"m_fr_{idx}", input_tokens=11, output_tokens=3),
                    started=started_f,
                    hold=gate_f,
                )
                ft = fresh_ws.call("turn/start", {"threadId": fresh_tid, "input": [{"type": "text", "text": "fresh tu", "text_elements": []}]})["turn"]["id"]
                assert started_f.wait(timeout=10.0)
                assert fresh_ws.wait_for_turn_event("turn/started", fresh_tid, ft, timeout=10.0) == "inProgress"

                obs_fresh = spawn_token_usage(proj, env, fresh_sock, fresh_tid, ft, with_trace=False)
                try:
                    time.sleep(0.4)
                    assert obs_fresh.poll() is None
                    gate_f.set()
                    f_out, f_err = obs_fresh.communicate(timeout=15)
                    assert obs_fresh.returncode == 0, f_err
                finally:
                    gate_f.set()
                    terminate_child(obs_fresh)

                f_res = json.loads(f_out)["result"]
                assert f_res["stop_reason"] == "turn_completed"
                assert f_res["latest"]["total"]["input_tokens"] == 11
                assert f_res["latest"]["total"]["output_tokens"] == 3
                assert fresh_ws.wait_for_turn_event("turn/completed", fresh_tid, ft, timeout=10.0) == "completed"
                assert cfg.read_bytes() == original_cfg
                assert not server.unexpected
