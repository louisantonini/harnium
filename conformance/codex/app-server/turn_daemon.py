"""Scoped Codex live turn control verification: steer and interrupt over an owned temporary isolated daemon with fake local Responses."""

MEMBERS = ['protocol.turn.interrupt', 'protocol.turn.steer']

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
sys.path.insert(0, str(Path(__file__).resolve().parent))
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
    """Local loopback Responses SSE server that can hold specific turns open on threading.Events."""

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
                    # Send headers and initial response.created so Codex stays inProgress while held.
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
    """Minimal RFC6455 client over AF_UNIX to drive threads and observe lifecycle notifications."""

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
        self.call("initialize", {"clientInfo": {"name": "codex-turn-daemon-test", "version": "0.1.0"}})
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


steer_gate = threading.Event()
interrupt_gate = threading.Event()
plan = [
    {
        "events": fx_mod.text_response("turn1-initial", response_id="resp_t1_1", item_id="msg_t1_1"),
        "hold": steer_gate,
    },
    {
        "events": fx_mod.text_response("turn1-steered", response_id="resp_t1_2", item_id="msg_t1_2"),
        "hold": None,
    },
    {
        "events": fx_mod.text_response("turn2-interruptible", response_id="resp_t2_1", item_id="msg_t2_1"),
        "hold": interrupt_gate,
    },
]

# 1. Verify against an owned temporary isolated Codex 0.179.0 local daemon + fake local Responses server.
with GatedResponsesServer(plan) as server, tempfile.TemporaryDirectory(prefix="harnctl-cxtd-") as tmp:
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

    # Help output exposes explicit --socket, --thread, --turn, and INPUT options.
    steer_help = run_cli(["codex", "--trace", "app-server", "turn", "steer", "--help"], env=env, cwd=proj)
    assert steer_help.returncode == 0, steer_help.stderr
    assert "Usage: app-server turn steer" in steer_help.stdout
    for flag in ("--socket <PATH>", "--thread <THREAD_ID>", "--turn <TURN_ID>", "<INPUT>"):
        assert flag in steer_help.stdout, (flag, steer_help.stdout)
    assert not steer_help.stderr

    int_help = run_cli(["codex", "--trace", "app-server", "turn", "interrupt", "--help"], env=env, cwd=proj)
    assert int_help.returncode == 0, int_help.stderr
    assert "Usage: app-server turn interrupt" in int_help.stdout
    for flag in ("--socket <PATH>", "--thread <THREAD_ID>", "--turn <TURN_ID>"):
        assert flag in int_help.stdout, (flag, int_help.stdout)
    assert not int_help.stderr

    # Capabilities report advertises protocol.turn.steer and protocol.turn.interrupt as instance-scoped.
    caps_res = run_cli(["codex", "capabilities"], env=env, cwd=proj)
    assert caps_res.returncode == 0, caps_res.stderr
    caps = json.loads(caps_res.stdout)["result"]
    for cap_id, cmd_path, effect in (
        ("protocol.turn.steer", "app-server turn steer", "submit"),
        ("protocol.turn.interrupt", "app-server turn interrupt", "stop"),
    ):
        entry = caps["reference"][cap_id]
        assert entry["implemented"] is True, entry
        assert entry["verified"] is True, entry
        assert entry["available"] is None, entry
        assert entry["requires_instance"] is True, entry
        assert entry["command"] == cmd_path, entry
        assert entry["contract"]["effect"] == effect, entry
        assert caps["commands"][cmd_path] == cap_id

    # Missing socket must fail cleanly and NEVER auto-start a daemon.
    missing_sock = sock_dir / "missing.sock"
    for cmd in (
        ["codex", "app-server", "turn", "steer", "--socket", str(missing_sock), "--thread", "t1", "--turn", "u1", "hi"],
        ["codex", "app-server", "turn", "interrupt", "--socket", str(missing_sock), "--thread", "t1", "--turn", "u1"],
    ):
        res = run_cli(cmd, env=env, cwd=proj)
        assert res.returncode != 0 and not res.stdout
    assert not missing_sock.exists() and not missing_sock.is_symlink()

    # Start owned temporary isolated Codex 0.179.0 daemon.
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
        deadline = time.monotonic() + 10.0
        while time.monotonic() < deadline and not sock_path.exists():
            if daemon_proc.poll() is not None:
                err = daemon_proc.stderr.read().decode("utf-8", errors="replace")
                raise RuntimeError(f"isolated daemon exited early: {daemon_proc.returncode} {err}")
            time.sleep(0.05)
        assert sock_path.exists(), "isolated daemon socket did not appear"

        driver = LocalDaemonWs(sock_path)
        try:
            thread_id = driver.call("thread/start", {"cwd": str(proj), "model": fx_mod.DEFAULT_MODEL})["thread"]["id"]
            assert thread_id

            # Idle thread: both steer and interrupt reject when no turn is active.
            idle_steer = run_cli(
                ["codex", "app-server", "turn", "steer", "--socket", str(sock_path), "--thread", thread_id, "--turn", "turn-missing", "nope"],
                env=env,
                cwd=proj,
            )
            assert idle_steer.returncode != 0 and not idle_steer.stdout
            assert "no active turn" in idle_steer.stderr.lower(), idle_steer.stderr

            idle_int = run_cli(
                ["codex", "app-server", "turn", "interrupt", "--socket", str(sock_path), "--thread", thread_id, "--turn", "turn-missing"],
                env=env,
                cwd=proj,
            )
            assert idle_int.returncode != 0 and not idle_int.stdout
            assert "no active turn" in idle_int.stderr.lower(), idle_int.stderr

            # Turn 1: held open by steer_gate. Verify stale/wrong ID rejection and exact live steer delivery.
            turn1 = driver.call(
                "turn/start",
                {
                    "threadId": thread_id,
                    "input": [{"type": "text", "text": "start turn one", "text_elements": []}],
                },
            )
            turn1_id = turn1["turn"]["id"]
            assert driver.wait_for_turn_event("turn/started", thread_id, turn1_id) == "inProgress"

            # Wrong turn ID rejected.
            wrong_turn = run_cli(
                ["codex", "app-server", "turn", "steer", "--socket", str(sock_path), "--thread", thread_id, "--turn", "wrong-turn-id", "rejected"],
                env=env,
                cwd=proj,
            )
            assert wrong_turn.returncode != 0 and not wrong_turn.stdout
            assert "expected active turn id" in wrong_turn.stderr, wrong_turn.stderr

            # Wrong thread ID rejected.
            wrong_thread = run_cli(
                ["codex", "app-server", "turn", "steer", "--socket", str(sock_path), "--thread", "01950000-0000-7000-8000-000000000099", "--turn", turn1_id, "rejected"],
                env=env,
                cwd=proj,
            )
            assert wrong_thread.returncode != 0 and not wrong_thread.stdout

            # Exact live (thread_id, turn1_id) steer succeeds over daemon socket.
            steer_token = "LIVE_DAEMON_STEER_TOKEN_0179"
            steer_res = run_cli(
                [
                    "codex",
                    f"--trace={trace_file}",
                    "app-server",
                    "turn",
                    "steer",
                    "--socket",
                    str(sock_path),
                    "--thread",
                    thread_id,
                    "--turn",
                    turn1_id,
                    steer_token,
                ],
                env=env,
                cwd=proj,
            )
            assert steer_res.returncode == 0, (steer_res.stderr, steer_res.stdout)
            assert not steer_res.stderr
            steer_payload = json.loads(steer_res.stdout)
            assert steer_payload["meta"] == dict(
                harness="codex",
                capability="protocol.turn.steer",
                implementation="daemon",
                outcome="dispatched",
            )
            assert steer_payload["result"]["thread_id"] == thread_id
            assert steer_payload["result"]["turn_id"] == turn1_id
            assert steer_payload["result"]["daemon"]["version"] == "0.179.0"
            assert Path(steer_payload["result"]["daemon"]["codex_home"]).resolve() == codex_home

            # Release steer_gate -> observable effect: Codex sends follow-up Responses request containing steer_token.
            steer_gate.set()
            assert driver.wait_for_turn_event("turn/completed", thread_id, turn1_id) == "completed"
            assert len(server.requests) >= 2, len(server.requests)
            assert any(steer_token in text for text in server.requests[1].input_texts(role="user")), (
                server.requests[1].input_texts()
            )

            # Stale completed turn1_id is rejected by both steer and interrupt.
            stale_steer = run_cli(
                ["codex", "app-server", "turn", "steer", "--socket", str(sock_path), "--thread", thread_id, "--turn", turn1_id, "too late"],
                env=env,
                cwd=proj,
            )
            assert stale_steer.returncode != 0 and not stale_steer.stdout

            stale_int = run_cli(
                ["codex", "app-server", "turn", "interrupt", "--socket", str(sock_path), "--thread", thread_id, "--turn", turn1_id],
                env=env,
                cwd=proj,
            )
            assert stale_int.returncode != 0 and not stale_int.stdout

            # Turn 2: held open by interrupt_gate. Verify stale turn1_id rejection and exact live interrupt effect.
            turn2 = driver.call(
                "turn/start",
                {
                    "threadId": thread_id,
                    "input": [{"type": "text", "text": "start turn two", "text_elements": []}],
                },
            )
            turn2_id = turn2["turn"]["id"]
            assert turn2_id != turn1_id
            assert driver.wait_for_turn_event("turn/started", thread_id, turn2_id) == "inProgress"

            # Stale previous turn1_id while turn2_id is active must be rejected.
            stale_active_int = run_cli(
                ["codex", "app-server", "turn", "interrupt", "--socket", str(sock_path), "--thread", thread_id, "--turn", turn1_id],
                env=env,
                cwd=proj,
            )
            assert stale_active_int.returncode != 0 and not stale_active_int.stdout
            assert "expected active turn id" in stale_active_int.stderr, stale_active_int.stderr

            # Exact live (thread_id, turn2_id) interrupt succeeds and produces observable interrupted completion.
            int_res = run_cli(
                [
                    "codex",
                    f"--trace={trace_file}",
                    "app-server",
                    "turn",
                    "interrupt",
                    "--socket",
                    str(sock_path),
                    "--thread",
                    thread_id,
                    "--turn",
                    turn2_id,
                ],
                env=env,
                cwd=proj,
            )
            assert int_res.returncode == 0, (int_res.stderr, int_res.stdout)
            assert not int_res.stderr
            int_payload = json.loads(int_res.stdout)
            assert int_payload["meta"] == dict(
                harness="codex",
                capability="protocol.turn.interrupt",
                implementation="daemon",
                outcome="confirmed",
            )
            assert int_payload["result"]["thread_id"] == thread_id
            assert int_payload["result"]["turn_id"] == turn2_id
            assert int_payload["result"]["terminal_status"] == "interrupted"
            assert int_payload["result"]["daemon"]["version"] == "0.179.0"
            assert Path(int_payload["result"]["daemon"]["codex_home"]).resolve() == codex_home

            # Observable effect on the thread driver: turn2 completed with status "interrupted".
            assert driver.wait_for_turn_event("turn/completed", thread_id, turn2_id) == "interrupted"

            # Repeating interrupt with the now-interrupted turn2_id must fail as stale.
            repeat_int = run_cli(
                ["codex", "app-server", "turn", "interrupt", "--socket", str(sock_path), "--thread", thread_id, "--turn", turn2_id],
                env=env,
                cwd=proj,
            )
            assert repeat_int.returncode != 0 and not repeat_int.stdout

            # Release interrupt_gate so background HTTP handler exits cleanly.
            interrupt_gate.set()
        finally:
            interrupt_gate.set()
            steer_gate.set()
            driver.close()

        # Verify trace receipts recorded both daemon turn capabilities.
        trace_lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
        assert (
            dict(
                harness="codex",
                capability="protocol.turn.steer",
                implementation="daemon",
                outcome="dispatched",
            )
            in trace_lines
        ), trace_lines
        assert (
            dict(
                harness="codex",
                capability="protocol.turn.interrupt",
                implementation="daemon",
                outcome="confirmed",
            )
            in trace_lines
        ), trace_lines
        assert not server.unexpected, server.unexpected
        assert not (codex_home / "auth.json").exists()
    finally:
        daemon_proc.send_signal(signal.SIGTERM)
        try:
            daemon_proc.wait(5)
        except subprocess.TimeoutExpired:
            daemon_proc.kill()
            daemon_proc.wait()

    # After daemon shutdown, targeting the same socket path must fail and NOT auto-start.
    for cmd in (
        ["codex", "app-server", "turn", "steer", "--socket", str(sock_path), "--thread", "t1", "--turn", "u1", "hi"],
        ["codex", "app-server", "turn", "interrupt", "--socket", str(sock_path), "--thread", "t1", "--turn", "u1"],
    ):
        stopped = run_cli(cmd, env=env, cwd=proj)
        assert stopped.returncode != 0 and not stopped.stdout
    assert not sock_path.exists() and not sock_path.is_symlink()

# 2. Version gating rejects mismatched Codex CLI revision before connecting.
with tempfile.TemporaryDirectory(prefix="harnctl-cxtd-ver-") as tmp:
    work = Path(tmp).resolve()
    fake = work / "codex"
    fake.write_text("#!/bin/sh\necho 'codex-cli 0.178.0'\n", encoding="utf-8")
    fake.chmod(0o700)
    env = dict(PATH=str(work), HOME=str(work), CODEX_HOME=str(work))
    for cmd in (
        ["codex", "app-server", "turn", "steer", "--socket", str(work / "missing.sock"), "--thread", "t1", "--turn", "u1", "hi"],
        ["codex", "app-server", "turn", "interrupt", "--socket", str(work / "missing.sock"), "--thread", "t1", "--turn", "u1"],
    ):
        gated = run_cli(cmd, env=env, cwd=work)
        assert gated.returncode != 0 and not gated.stdout
        assert "binding unavailable" in gated.stderr or "operation unavailable" in gated.stderr or "unsupported Codex revision" in gated.stderr, gated.stderr

print("Codex isolated daemon live turn steer and interrupt passed.")
