"""Scoped Codex live turn start verification over an owned temporary isolated daemon with fake local Responses."""

MEMBERS = ['protocol.turn.start']

import base64
from concurrent.futures import ThreadPoolExecutor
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

REVISION = os.environ["HARNCTL_TARGET_REVISION"]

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
        self.call("initialize", {"clientInfo": {"name": "codex-turn-start-test", "version": "0.1.0"}})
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


def start_daemon(sock_path: Path, *, env, cwd):
    proc = subprocess.Popen(
        ["codex", "app-server", "--listen", f"unix://{sock_path}"],
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )
    deadline = time.monotonic() + 10.0
    while time.monotonic() < deadline and not sock_path.exists():
        if proc.poll() is not None:
            err = proc.stderr.read().decode("utf-8", errors="replace")
            raise RuntimeError(f"isolated daemon exited early: {proc.returncode} {err}")
        time.sleep(0.05)
    if not sock_path.exists():
        proc.kill()
        proc.wait()
        raise RuntimeError("isolated daemon socket did not appear")
    return proc


def stop_daemon(proc):
    proc.send_signal(signal.SIGTERM)
    try:
        proc.wait(5)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait()


def check_concurrent_clients(driver, thread_id, sock_path, gate, server, env, proj, trace_file):
    params = {"threadId": thread_id}
    peer = LocalDaemonWs(sock_path)
    barrier = threading.Barrier(2)
    prompts = {"concurrent-input-A", "concurrent-input-B"}

    def submit(client, text):
        barrier.wait(timeout=5)
        turn = client.call("turn/start", {**params, "input": [{"type": "text", "text": text}]})
        return turn["turn"]

    try:
        # Membership is per connection. Joining the loaded thread leaves the original client subscribed.
        assert peer.call("thread/unsubscribe", params)["status"] == "notSubscribed"
        joined = peer.call("thread/resume", {**params, "excludeTurns": True})
        assert joined["thread"]["id"] == thread_id
        offset = len(server.requests)
        with ThreadPoolExecutor(max_workers=2) as pool:
            first_turn, second_turn = pool.map(submit, [driver, peer], sorted(prompts))
        first = first_turn["id"]
        assert first == second_turn["id"], (first_turn, second_turn)
        for client in (driver, peer):
            assert client.wait_for_turn_event("turn/started", thread_id, first) == "inProgress"

        assert peer.call("thread/unsubscribe", params)["status"] == "unsubscribed"
        assert peer.call("thread/unsubscribe", params)["status"] == "notSubscribed"
        args = ["codex", f"--trace={trace_file}", "app-server", "turn", "status",
                "--socket", str(sock_path), "--thread", thread_id]
        status = run_cli(args, env=env, cwd=proj)
        assert status.returncode == 0, status.stderr
        assert json.loads(status.stdout)["result"]["active_turn"]["id"] == first
        gate.set()
        assert driver.wait_for_turn_event("turn/completed", thread_id, first) == "completed"

        # Read on the unsubscribed socket to drain any notifications preceding this response.
        snapshot = peer.call("thread/read", {**params, "includeTurns": True})["thread"]
        assert not any(n.get("method") == "turn/completed" and
                       n["params"]["turn"]["id"] == first for n in peer._notifications)
        assert [t["status"] for t in snapshot["turns"] if t["id"] == first] == ["completed"]
        assert len(server.requests) > offset
        assert prompts.issubset(server.requests[-1].input_texts(role="user"))

        assert driver.call("thread/unsubscribe", params)["status"] == "unsubscribed"
    finally:
        gate.set()
        peer.close()

    status = run_cli(args, env=env, cwd=proj)
    assert status.returncode == 0, status.stderr
    result = json.loads(status.stdout)["result"]
    assert result["loaded"] and result["thread_status"] == "idle"
    assert result["latest_turn"] == {"id": first, "status": "completed"}
    return first_turn


concurrent_gate = threading.Event()
turn1_gate = threading.Event()
plan = [
    {
        "events": fx_mod.text_response("turn1-started-ok", response_id="resp_ts_1", item_id="msg_ts_1"),
        "hold": turn1_gate,
    },
    {
        "events": fx_mod.text_response("turn2-started-ok", response_id="resp_ts_2", item_id="msg_ts_2"),
        "hold": None,
    },
    {
        "events": fx_mod.text_response("concurrent-1", response_id="resp_ts_3", item_id="msg_ts_3"),
        "hold": concurrent_gate,
    },
    {
        "events": fx_mod.text_response("concurrent-2", response_id="resp_ts_4", item_id="msg_ts_4"),
        "hold": concurrent_gate,
    },
]

# Verify against an owned temporary isolated Codex local daemon + fake local Responses server.
with GatedResponsesServer(plan) as server, tempfile.TemporaryDirectory(prefix="harnctl-cxts-") as tmp:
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

    # Help output exposes explicit --socket, --thread, --client-message-id, and INPUT options.
    help_res = run_cli(["codex", "--trace", "app-server", "turn", "start", "--help"], env=env, cwd=proj)
    assert help_res.returncode == 0, help_res.stderr
    assert "Usage: app-server turn start" in help_res.stdout
    for flag in ("--socket <PATH>", "--thread <THREAD_ID>", "--client-message-id <ID>", "<INPUT>"):
        assert flag in help_res.stdout, (flag, help_res.stdout)
    assert not help_res.stderr

    # Capabilities report advertises protocol.turn.start as instance-scoped submit.
    caps_res = run_cli(["codex", "bindings"], env=env, cwd=proj)
    assert caps_res.returncode == 0, caps_res.stderr
    caps = json.loads(caps_res.stdout)["result"]
    entry = caps["interfaces"]["app-server"]["protocol.turn.start"]
    assert entry["implemented"] is True, entry
    assert entry["available"] is None, entry
    assert entry["requires_instance"] is True, entry
    assert entry["command"] == "app-server turn start", entry
    assert entry["contract"]["effect"] == "submit", entry
    assert caps["commands"]["app-server turn start"] == "protocol.turn.start"

    # Missing socket fails cleanly and NEVER auto-starts a daemon.
    missing_sock = sock_dir / "missing.sock"
    missing_res = run_cli(
        ["codex", "app-server", "turn", "start", "--socket", str(missing_sock), "--thread", "t1", "hello"],
        env=env,
        cwd=proj,
    )
    assert missing_res.returncode != 0 and not missing_res.stdout
    assert not missing_sock.exists() and not missing_sock.is_symlink()

    trace_file = trace_arg if trace_arg is not None else root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    sock_path = sock_dir / "daemon.sock"
    daemon_proc = start_daemon(sock_path, env=env, cwd=proj)
    thread_id = None
    try:
        driver = LocalDaemonWs(sock_path)
        try:
            thread_id = driver.call("thread/start", {"cwd": str(proj), "model": fx_mod.DEFAULT_MODEL})["thread"]["id"]
            assert thread_id

            # Unknown thread ID is rejected before turn/start.
            unknown_res = run_cli(
                [
                    "codex",
                    "app-server",
                    "turn",
                    "start",
                    "--socket",
                    str(sock_path),
                    "--thread",
                    "01950000-0000-7000-8000-000000000099",
                    "should not run",
                ],
                env=env,
                cwd=proj,
            )
            assert unknown_res.returncode != 0 and not unknown_res.stdout

            # Idle loaded thread: Turn 1 starts via CLI while held open by turn1_gate.
            token1 = "LIVE_DAEMON_TURN_START_ONE_0179"
            start1 = run_cli(
                [
                    "codex",
                    f"--trace={trace_file}",
                    "app-server",
                    "turn",
                    "start",
                    "--socket",
                    str(sock_path),
                    "--thread",
                    thread_id,
                    "--client-message-id",
                    "msg_start_1",
                    token1,
                ],
                env=env,
                cwd=proj,
            )
            assert start1.returncode == 0, (start1.stderr, start1.stdout)
            assert not start1.stderr
            p1 = json.loads(start1.stdout)
            assert p1["meta"] == dict(
                harness="codex",
                namespace="app-server", binding="protocol.turn.start",
                implementation="daemon",
                outcome="dispatched",
            )
            assert p1["result"]["thread_id"] == thread_id
            turn1_id = p1["result"]["turn_id"]
            assert turn1_id
            assert p1["result"]["status"] == "inProgress"
            turn1_native = p1["result"]["response"]["turn"]
            assert turn1_native["id"] == turn1_id, turn1_native
            assert turn1_native["status"] == "inProgress", turn1_native
            assert turn1_native["items"] == [], turn1_native
            assert turn1_native["itemsView"] == "notLoaded", turn1_native
            assert turn1_native["rootTurnId"] == p1["result"]["root_turn_id"], turn1_native
            for key in ("items", "itemsView", "rootTurnId", "clientTurnId", "error", "startedAt", "completedAt", "durationMs"):
                assert key in turn1_native, (key, turn1_native)
            assert p1["result"]["daemon"]["version"] == REVISION
            assert Path(p1["result"]["daemon"]["codex_home"]).resolve() == codex_home

            assert driver.wait_for_turn_event("turn/started", thread_id, turn1_id) == "inProgress"

            # Active thread guard: turn start MUST reject while Turn 1 is active (must NOT steer).
            busy_token = "REJECTED_WHILE_ACTIVE_0179"
            busy_res = run_cli(
                [
                    "codex",
                    "app-server",
                    "turn",
                    "start",
                    "--socket",
                    str(sock_path),
                    "--thread",
                    thread_id,
                    busy_token,
                ],
                env=env,
                cwd=proj,
            )
            assert busy_res.returncode != 0 and not busy_res.stdout
            assert "already has an active turn" in busy_res.stderr, busy_res.stderr

            # Release Turn 1 and verify completion + exact delivered prompt (and NO busy_token).
            turn1_gate.set()
            assert driver.wait_for_turn_event("turn/completed", thread_id, turn1_id) == "completed"
            assert len(server.requests) == 1, len(server.requests)
            assert any(token1 in text for text in server.requests[0].input_texts(role="user")), (
                server.requests[0].input_texts()
            )
            assert not any(busy_token in text for text in server.requests[0].input_texts()), (
                server.requests[0].input_texts()
            )

            # Thread is idle again: Turn 2 starts cleanly with a distinct turn ID.
            token2 = "LIVE_DAEMON_TURN_START_TWO_0179"
            start2 = run_cli(
                [
                    "codex",
                    "app-server",
                    "turn",
                    "start",
                    "--socket",
                    str(sock_path),
                    "--thread",
                    thread_id,
                    token2,
                ],
                env=env,
                cwd=proj,
            )
            assert start2.returncode == 0, (start2.stderr, start2.stdout)
            assert not start2.stderr
            p2 = json.loads(start2.stdout)
            turn2_id = p2["result"]["turn_id"]
            assert turn2_id and turn2_id != turn1_id
            assert p2["result"]["status"] == "inProgress"
            assert driver.wait_for_turn_event("turn/completed", thread_id, turn2_id) == "completed"
            assert len(server.requests) == 2, len(server.requests)
            assert any(token2 in text for text in server.requests[1].input_texts(role="user")), (
                server.requests[1].input_texts()
            )
            native_turn = check_concurrent_clients(driver, thread_id, sock_path, concurrent_gate, server, env, proj, trace_file)
            assert set(turn1_native.keys()) == set(native_turn.keys()), (turn1_native, native_turn)
            turn2_native = p2["result"]["response"]["turn"]
            assert turn2_native["rootTurnId"] == turn2_id, turn2_native
            assert set(turn2_native.keys()) == set(native_turn.keys()), (turn2_native, native_turn)
            delivered = len(server.requests)
        finally:
            turn1_gate.set()
            driver.close()
    finally:
        stop_daemon(daemon_proc)

    # After daemon shutdown, targeting the same socket must fail and NOT auto-start.
    stopped = run_cli(
        ["codex", "app-server", "turn", "start", "--socket", str(sock_path), "--thread", thread_id, "nope"],
        env=env,
        cwd=proj,
    )
    assert stopped.returncode != 0 and not stopped.stdout
    assert not sock_path.exists() and not sock_path.is_symlink()

    # Restart a fresh daemon on the same codex_home: persisted thread is now notLoaded.
    # turn start MUST reject notLoaded and MUST NOT implicitly resume it.
    sock_path2 = sock_dir / "daemon2.sock"
    daemon_proc2 = start_daemon(sock_path2, env=env, cwd=proj)
    try:
        not_loaded = run_cli(
            [
                "codex",
                "app-server",
                "turn",
                "start",
                "--socket",
                str(sock_path2),
                "--thread",
                thread_id,
                "should not resume",
            ],
            env=env,
            cwd=proj,
        )
        assert not_loaded.returncode != 0 and not not_loaded.stdout
        assert "not loaded" in not_loaded.stderr, not_loaded.stderr

        # Verify persisted thread stayed unloaded (no implicit thread/resume).
        loaded_check = run_cli(
            ["codex", "app-server", "session", "loaded", "--socket", str(sock_path2)],
            env=env,
            cwd=proj,
        )
        assert loaded_check.returncode == 0, loaded_check.stderr
        loaded_ids = json.loads(loaded_check.stdout)["result"]["threads"]
        assert thread_id not in loaded_ids, loaded_ids
        assert len(server.requests) == delivered, len(server.requests)
    finally:
        stop_daemon(daemon_proc2)

    trace_lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
    assert (
        dict(
            harness="codex",
            namespace="app-server", binding="protocol.turn.start",
            controls=[],
            implementation="daemon",
            outcome="dispatched",
        )
        in trace_lines
    ), trace_lines
    assert not server.unexpected, server.unexpected
    assert not (codex_home / "auth.json").exists()
