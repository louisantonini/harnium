"""Scoped Codex thread/tokenUsage/updated observation verification over an owned temporary isolated daemon."""

MEMBERS = ['session.event.thread.token_usage.updated']

import base64
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import codex_fixture as fx_mod

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None


def run_cli(args, *, env, cwd, timeout=20):
    return subprocess.run(
        [binary, *args],
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        timeout=timeout,
        capture_output=True,
        text=True,
    )


class GatedResponsesServer:
    """Local loopback Responses SSE server that holds a turn open on a threading.Event."""

    def __init__(self, plan):
        self._plan = list(plan)
        self._lock = threading.Lock()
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

                raw = fx_mod._read_request_body(self)
                body = json.loads(raw.decode("utf-8")) if raw else None
                headers = {k.lower(): v for k, v in self.headers.items()}
                captured = fx_mod.CapturedRequest("POST", self.path, headers, raw, body)
                with server._lock:
                    server.requests.append(captured)
                    step = server._plan.pop(0) if server._plan else None

                if step is None:
                    events = fx_mod.text_response("fallback-ok")
                    hold = None
                else:
                    events = step["events"]
                    hold = step.get("hold")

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
                        hold.wait(timeout=15.0)
                        self.wfile.write(rest_chunk)
                        self.wfile.flush()
                    except (BrokenPipeError, ConnectionResetError, OSError):
                        pass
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


class LocalDaemonWs:
    """Minimal RFC6455 client over AF_UNIX to drive threads on the owned test daemon."""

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
        self.call("initialize", {"clientInfo": {"name": "codex-token-usage-test", "version": "0.1.0"}})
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
            if reply.get("id") == req_id:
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


turn_gate = threading.Event()
plan = [
    {
        "events": fx_mod.text_response("token-usage-turn-ok", response_id="resp_tu1", item_id="msg_tu1"),
        "hold": turn_gate,
    },
]

with GatedResponsesServer(plan) as server, tempfile.TemporaryDirectory(prefix="harnctl-cxtu-") as tmp:
    root = Path(tmp).resolve()
    home = root / "home"
    codex_home = root / "codex_home"
    proj = root / "proj"
    sock_dir = root / "sock"
    tmpdir = root / "tmp"
    for p in (home, codex_home, proj, sock_dir, tmpdir):
        p.mkdir(mode=0o700)

    (codex_home / "config.toml").write_text(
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

    # Help output exposes explicit --socket, --thread, --turn, --limit, --timeout-ms, --until-turn-end.
    help_res = run_cli(["codex", "app-server", "session", "token-usage", "--help"], env=env, cwd=proj)
    assert help_res.returncode == 0, help_res.stderr
    assert "Usage: app-server session token-usage" in help_res.stdout
    for opt in (
        "--socket <PATH>",
        "--thread <THREAD_ID>",
        "--turn <TURN_ID>",
        "--limit <COUNT>",
        "--timeout-ms <MS>",
        "--until-turn-end",
    ):
        assert opt in help_res.stdout, f"missing {opt} in {help_res.stdout}"
    assert not help_res.stderr

    # Capabilities report advertises session.event.thread.token_usage.updated as instance-scoped observe op.
    caps_res = run_cli(["codex", "bindings"], env=env, cwd=proj)
    assert caps_res.returncode == 0, caps_res.stderr
    caps = json.loads(caps_res.stdout)["result"]
    entry = caps["interfaces"]["app-server"]["session.event.thread.token_usage.updated"]
    assert entry["implemented"] is True, entry
    assert entry["available"] is None, entry
    assert entry["requires_instance"] is True, entry
    assert entry["command"] == "app-server session token-usage", entry
    assert entry["contract"]["effect"] == "observe", entry
    assert caps["commands"]["app-server session token-usage"] == "session.event.thread.token_usage.updated"

    # Missing socket must fail cleanly and NEVER auto-start a daemon.
    missing_sock = sock_dir / "missing.sock"
    missing_res = run_cli(
        ["codex", "app-server", "session", "token-usage", "--socket", str(missing_sock), "--thread", "t1"],
        env=env,
        cwd=proj,
    )
    assert missing_res.returncode != 0 and not missing_res.stdout
    assert not missing_sock.exists() and not missing_sock.is_symlink()

    # Start owned temporary isolated Codex daemon.
    sock_path = sock_dir / "daemon.sock"
    daemon_proc = subprocess.Popen(
        ["codex", "app-server", "--listen", f"unix://{sock_path}"],
        cwd=proj,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )
    trace_file = trace_arg if trace_arg is not None else root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)
    try:
        deadline = time.monotonic() + 15.0
        while not (sock_path.exists() or sock_path.is_symlink()):
            if daemon_proc.poll() is not None:
                stderr = daemon_proc.stderr.read().decode("utf-8", errors="replace")
                raise RuntimeError(f"daemon exited early ({daemon_proc.returncode}): {stderr}")
            if time.monotonic() > deadline:
                raise TimeoutError("timed out waiting for daemon socket")
            time.sleep(0.05)

        driver = LocalDaemonWs(sock_path)
        try:
            started_thread = driver.call(
                "thread/start",
                {"cwd": str(proj), "ephemeral": False},
            )
            thread_id = started_thread["thread"]["id"]

            # Start a gated turn on the loaded thread.
            started_turn = driver.call(
                "turn/start",
                {
                    "threadId": thread_id,
                    "input": [{"type": "text", "text": "hello token usage"}],
                },
            )
            turn_id = started_turn["turn"]["id"]
            driver.wait_for_turn_event("turn/started", thread_id, turn_id, timeout=10.0)

            # Launch bounded token-usage observation while the turn is active, then release the gate.
            obs_proc = subprocess.Popen(
                [
                    binary,
                    "codex",
                    f"--trace={trace_file}",
                    "app-server",
                    "session",
                    "token-usage",
                    "--socket",
                    str(sock_path),
                    "--thread",
                    thread_id,
                    "--turn",
                    turn_id,
                    "--until-turn-end",
                    "--limit",
                    "64",
                    "--timeout-ms",
                    "10000",
                ],
                cwd=proj,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            time.sleep(0.4)
            turn_gate.set()
            stdout, stderr = obs_proc.communicate(timeout=15)
            assert obs_proc.returncode == 0, f"session token-usage failed: {stderr}"

            envelope = json.loads(stdout)
            assert envelope["meta"] == {
                "harness": "codex",
                "namespace": "app-server", "binding": "session.event.thread.token_usage.updated",
                "implementation": "daemon",
                "outcome": "observed",
            }, envelope["meta"]

            res = envelope["result"]
            assert res["thread_id"] == thread_id, res
            assert res["turn_filter"] == turn_id, res
            assert res["until_turn_end"] is True, res
            assert res["stop_reason"] == "turn_completed", res
            assert res["truncated"] is False, res
            assert res["initial_status"]["thread_status"] == "active", res
            assert res["subscription"] == {
                "method": "thread/resume",
                "exclude_turns": True,
                "unsubscribed": True,
            }, res["subscription"]

            updates = res["updates"]
            assert res["observed_count"] == len(updates), res
            assert len(updates) >= 1, res
            assert res["dropped_other_method_count"] >= 1, res
            assert all(u["method"] == "thread/tokenUsage/updated" for u in updates), updates
            assert all(u["thread_id"] == thread_id for u in updates), updates
            assert all(u["turn_id"] == turn_id for u in updates), updates
            assert res["latest"] == updates[-1], res
            latest = res["latest"]
            assert latest["total"]["total_tokens"] > 0, latest
            assert latest["last"]["total_tokens"] > 0, latest
            for section in ("total", "last"):
                for field in (
                    "total_tokens",
                    "input_tokens",
                    "cached_input_tokens",
                    "cache_write_input_tokens",
                    "output_tokens",
                    "reasoning_output_tokens",
                ):
                    assert isinstance(latest[section][field], int), (section, field, latest)

            # Confirm turn completion on driver and compare native notification params in order.
            driver.wait_for_turn_event("turn/completed", thread_id, turn_id, timeout=10.0)
            native_usage_notifs = [
                n["params"]
                for n in driver._notifications
                if n.get("method") == "thread/tokenUsage/updated"
                and (n.get("params") or {}).get("threadId") == thread_id
                and (n.get("params") or {}).get("turnId") == turn_id
            ]
            assert native_usage_notifs, driver._notifications
            observed_params = [u["params"] for u in updates]
            assert observed_params == native_usage_notifs[-len(observed_params):], (
                observed_params,
                native_usage_notifs,
            )
            for u in updates:
                p_tu = u["params"]["tokenUsage"]
                assert u["total"]["total_tokens"] == p_tu["total"]["totalTokens"], u
                assert u["total"]["cache_write_input_tokens"] == p_tu["total"].get("cacheWriteInputTokens"), u
                assert u["last"]["total_tokens"] == p_tu["last"]["totalTokens"], u
                assert u["last"]["cache_write_input_tokens"] == p_tu["last"].get("cacheWriteInputTokens"), u
                assert u["model_context_window"] == p_tu.get("modelContextWindow"), u
                assert isinstance(u["emitted_at_ms"], int) and u["emitted_at_ms"] > 0, u
                assert u["notification"] == {
                    "method": "thread/tokenUsage/updated",
                    "params": u["params"],
                    "emittedAtMs": u["emitted_at_ms"],
                }, u
            idle_res = run_cli(
                [
                    "codex",
                    "app-server",
                    "session",
                    "token-usage",
                    "--socket",
                    str(sock_path),
                    "--thread",
                    thread_id,
                    "--timeout-ms",
                    "150",
                ],
                env=env,
                cwd=proj,
            )
            assert idle_res.returncode == 0, idle_res.stderr
            idle_payload = json.loads(idle_res.stdout)["result"]
            assert idle_payload["stop_reason"] == "timeout", idle_payload
            assert idle_payload["initial_status"]["thread_status"] == "idle", idle_payload
            assert idle_payload["truncated"] is False, idle_payload
            assert idle_payload["subscription"]["unsubscribed"] is True, idle_payload
            assert all(
                u["method"] == "thread/tokenUsage/updated" and u["thread_id"] == thread_id
                for u in idle_payload["updates"]
            ), idle_payload

            # Unknown/unloaded thread must fail closed and never mutate loaded threads.
            before_loaded = driver.call("thread/loaded/list", {})["data"]
            unknown_res = run_cli(
                [
                    "codex",
                    "app-server",
                    "session",
                    "token-usage",
                    "--socket",
                    str(sock_path),
                    "--thread",
                    "00000000-0000-0000-0000-000000000000",
                    "--timeout-ms",
                    "200",
                ],
                env=env,
                cwd=proj,
            )
            assert unknown_res.returncode != 0 and not unknown_res.stdout
            after_loaded = driver.call("thread/loaded/list", {})["data"]
            assert after_loaded == before_loaded, (before_loaded, after_loaded)
        finally:
            turn_gate.set()
            driver.close()
    finally:
        turn_gate.set()
        if daemon_proc.poll() is None:
            daemon_proc.send_signal(signal.SIGTERM)
            try:
                daemon_proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                daemon_proc.kill()
                daemon_proc.wait(timeout=5)

    assert not server.unexpected, f"unexpected HTTP requests: {server.unexpected}"
    assert trace_file.is_file(), "trace file was not created"
    records = [json.loads(line) for line in trace_file.read_text(encoding="utf-8").splitlines() if line.strip()]
    assert any(
        r.get("harness") == "codex"
        and r.get("binding") == "session.event.thread.token_usage.updated"
        and r.get("implementation") == "daemon"
        and r.get("outcome") == "observed"
        for r in records
    ), records

print("codex_token_usage.py passed")
