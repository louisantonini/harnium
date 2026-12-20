"""Scoped Codex active turn status inspection verification over an owned temporary isolated daemon."""

MEMBERS = ['protocol.turn.status', 'session.thread.queue.list']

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

REVISION = os.environ["HARNCTL_TARGET_REVISION"]

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None


def check_thread_metadata(driver, result):
    native = driver.call("thread/read", {"threadId": result["thread_id"], "includeTurns": False})["thread"]
    assert native["id"] == result["thread_id"]
    assert result["can_accept_direct_input"] is native["canAcceptDirectInput"]
    assert result["parent_thread_id"] == native["parentThreadId"]
    assert result["attached_to_thread_id"] == native["attachedToThreadId"]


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
        self.call("initialize", {"capabilities": {"experimentalApi": True}, "clientInfo": {"name": "codex-status-test", "version": "0.1.0"}})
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
        "events": fx_mod.text_response("status-turn-ok", response_id="resp_s1", item_id="msg_s1"),
        "hold": turn_gate,
    },
]

# 1. Verify against an owned temporary isolated Codex local daemon + fake local Responses server.
with GatedResponsesServer(plan) as server, tempfile.TemporaryDirectory(prefix="harnctl-cxst-") as tmp:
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

    # Help output exposes explicit --socket and --thread options.
    help_res = run_cli(["codex", "--trace", "app-server", "turn", "status", "--help"], env=env, cwd=proj)
    assert help_res.returncode == 0, help_res.stderr
    assert "Usage: app-server turn status" in help_res.stdout
    assert "--socket <PATH>" in help_res.stdout
    assert "--thread <THREAD_ID>" in help_res.stdout
    assert not help_res.stderr

    # Capabilities report advertises protocol.turn.status as instance-scoped read operation.
    caps_res = run_cli(["codex", "bindings"], env=env, cwd=proj)
    assert caps_res.returncode == 0, caps_res.stderr
    caps = json.loads(caps_res.stdout)["result"]
    entry = caps["interfaces"]["app-server"]["protocol.turn.status"]
    assert entry["implemented"] is True, entry
    assert entry["available"] is None, entry
    assert entry["requires_instance"] is True, entry
    assert entry["command"] == "app-server turn status", entry
    assert entry["contract"]["effect"] == "read", entry
    assert caps["commands"]["app-server turn status"] == "protocol.turn.status"

    # Missing socket must fail cleanly and NEVER auto-start a daemon.
    missing_sock = sock_dir / "missing.sock"
    missing_res = run_cli(
        ["codex", "app-server", "turn", "status", "--socket", str(missing_sock), "--thread", "t1"],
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

            # 1a. Freshly started idle persisted thread (before first turn).
            idle_res = run_cli(
                ["codex", "app-server", "turn", "status", "--socket", str(sock_path), "--thread", thread_id],
                env=env,
                cwd=proj,
            )
            assert idle_res.returncode == 0, (idle_res.stderr, idle_res.stdout)
            idle_body = json.loads(idle_res.stdout)
            assert idle_body["meta"] == dict(
                harness="codex",
                namespace="app-server", binding="protocol.turn.status",
                implementation="daemon",
                outcome="observed",
            )
            assert idle_body["result"]["thread_id"] == thread_id
            assert idle_body["result"]["loaded"] is True
            check_thread_metadata(driver, idle_body["result"])
            assert idle_body["result"]["ephemeral"] is False
            assert idle_body["result"]["thread_status"] == "idle"
            assert idle_body["result"]["active"] is False
            assert idle_body["result"]["active_flags"] == []
            assert idle_body["result"]["active_turn"] is None
            assert idle_body["result"]["latest_turn"] is None

            # 1b. Start an active turn held open by turn_gate and inspect read-only status.
            turn1 = driver.call(
                "turn/start",
                {
                    "threadId": thread_id,
                    "input": [{"type": "text", "text": "inspect active turn", "text_elements": []}],
                },
            )
            turn1_id = turn1["turn"]["id"]
            assert driver.wait_for_turn_event("turn/started", thread_id, turn1_id) == "inProgress"

            active_res = run_cli(
                [
                    "codex",
                    f"--trace={trace_file}",
                    "app-server",
                    "turn",
                    "status",
                    "--socket",
                    str(sock_path),
                    "--thread",
                    thread_id,
                ],
                env=env,
                cwd=proj,
            )
            assert active_res.returncode == 0, (active_res.stderr, active_res.stdout)
            assert not active_res.stderr
            active_body = json.loads(active_res.stdout)
            assert active_body["meta"] == dict(
                harness="codex",
                namespace="app-server", binding="protocol.turn.status",
                implementation="daemon",
                outcome="observed",
            )
            assert active_body["result"]["thread_id"] == thread_id
            assert active_body["result"]["loaded"] is True
            check_thread_metadata(driver, active_body["result"])
            assert active_body["result"]["ephemeral"] is False
            assert active_body["result"]["thread_status"] == "active"
            assert active_body["result"]["active"] is True
            assert active_body["result"]["active_flags"] == []
            assert active_body["result"]["active_turn"] == {"id": turn1_id, "status": "inProgress"}
            assert active_body["result"]["latest_turn"] == {"id": turn1_id, "status": "inProgress"}
            assert active_body["result"]["daemon"]["version"] == REVISION
            assert Path(active_body["result"]["daemon"]["codex_home"]).resolve() == codex_home

            # Read a held turn's queue from another connection without consuming it.
            def page(*options):
                result = run_cli(
                    ["codex", f"--trace={trace_file}", "app-server", "session", "queue", "list",
                     "--socket", str(sock_path), "--thread", thread_id, *options], env=env, cwd=proj)
                assert result.returncode == 0, result.stderr
                row = json.loads(result.stdout)["result"]
                assert row["thread_id"] == thread_id
                return row

            assert page()["data"] == []
            queued = [driver.call("thread/queue/add", {
                "threadId": thread_id, "clientUserMessageId": marker,
                "input": [{"type": "text", "text": marker, "text_elements": []}],
            })["queuedSubmission"] for marker in ("queued-cedar", "queued-olive")]
            driver.close()
            first = page("--limit", "1")
            assert first["next_cursor"]
            second = page("--cursor", first["next_cursor"], "--limit", "1")
            assert first["data"] + second["data"] == queued
            assert second["next_cursor"] is None
            assert page()["data"] == queued
            driver = LocalDaemonWs(sock_path)
            driver.call("thread/resume", {"threadId": thread_id, "excludeTurns": True})
            for item in queued:
                driver.call("thread/queue/delete", {"threadId": thread_id, "queuedSubmissionId": item["id"]})
            assert page()["data"] == []

            # 1c. Release turn_gate, wait for completion, and observe idle + completed latest_turn.
            turn_gate.set()
            assert driver.wait_for_turn_event("turn/completed", thread_id, turn1_id) == "completed"

            done_res = run_cli(
                ["codex", "app-server", "turn", "status", "--socket", str(sock_path), "--thread", thread_id],
                env=env,
                cwd=proj,
            )
            assert done_res.returncode == 0, (done_res.stderr, done_res.stdout)
            done_body = json.loads(done_res.stdout)["result"]
            assert done_body["loaded"] is True
            check_thread_metadata(driver, done_body)
            assert done_body["thread_status"] == "idle"
            assert done_body["active"] is False
            assert done_body["active_turn"] is None
            assert done_body["latest_turn"] == {"id": turn1_id, "status": "completed"}

            # 1d. Ephemeral loaded thread is inspected read-only without calling thread/turns/list.
            eph_id = driver.call("thread/start", {"cwd": str(proj), "ephemeral": True})["thread"]["id"]
            eph_res = run_cli(
                ["codex", "app-server", "turn", "status", "--socket", str(sock_path), "--thread", eph_id],
                env=env,
                cwd=proj,
            )
            assert eph_res.returncode == 0, (eph_res.stderr, eph_res.stdout)
            eph_body = json.loads(eph_res.stdout)["result"]
            assert eph_body["thread_id"] == eph_id
            assert eph_body["loaded"] is True
            check_thread_metadata(driver, eph_body)
            assert eph_body["ephemeral"] is True
            assert eph_body["thread_status"] == "idle"
            assert eph_body["active"] is False
            assert eph_body["active_turn"] is None
            assert eph_body["latest_turn"] is None

            # 1e. Unknown thread ID and malformed inputs fail cleanly.
            regular_file = root / "not_a_socket"
            regular_file.write_text("plain file", encoding="utf-8")
            queue = ["app-server", "session", "queue", "list", "--socket", str(sock_path)]
            for bad in (
                queue, [*queue, "--thread", "bad id"], [*queue, "--thread", thread_id, "--limit", "0"],
                ["app-server", "turn", "status"],
                ["app-server", "turn", "status", "--socket", str(sock_path)],
                ["app-server", "turn", "status", "--socket", str(regular_file), "--thread", thread_id],
                ["app-server", "turn", "status", "--socket", f"unix://{sock_path}", "--thread", thread_id],
                ["app-server", "turn", "status", "--socket", str(sock_path), "--thread", ""],
                ["app-server", "turn", "status", "--socket", str(sock_path), "--thread", "01950000-0000-7000-8000-000000000099"],
            ):
                bad_res = run_cli(["codex", *bad], env=env, cwd=proj)
                assert bad_res.returncode != 0 and not bad_res.stdout, (bad, bad_res.returncode, bad_res.stderr)
        finally:
            turn_gate.set()
            driver.close()

        # Verify trace receipt recorded protocol.turn.status.
        trace_lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
        assert (
            dict(
                harness="codex",
                namespace="app-server", binding="protocol.turn.status",
                implementation="daemon",
                outcome="observed",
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
    stopped = run_cli(
        ["codex", "app-server", "turn", "status", "--socket", str(sock_path), "--thread", "t1"],
        env=env,
        cwd=proj,
    )
    assert stopped.returncode != 0 and not stopped.stdout
    assert not sock_path.exists() and not sock_path.is_symlink()

    # 1f. Start a fresh daemon on the same codex_home: persisted thread_id is notLoaded and must NOT be resumed.
    sock_path2 = sock_dir / "daemon2.sock"
    daemon_proc2 = subprocess.Popen(
        ["codex", "app-server", "--listen", f"unix://{sock_path2}"],
        cwd=proj,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )
    try:
        deadline = time.monotonic() + 10.0
        while time.monotonic() < deadline and not sock_path2.exists():
            if daemon_proc2.poll() is not None:
                err = daemon_proc2.stderr.read().decode("utf-8", errors="replace")
                raise RuntimeError(f"second daemon exited early: {daemon_proc2.returncode} {err}")
            time.sleep(0.05)
        assert sock_path2.exists(), "second isolated daemon socket did not appear"

        unloaded_res = run_cli(
            ["codex", "app-server", "turn", "status", "--socket", str(sock_path2), "--thread", thread_id],
            env=env,
            cwd=proj,
        )
        assert unloaded_res.returncode == 0, (unloaded_res.stderr, unloaded_res.stdout)
        unloaded_body = json.loads(unloaded_res.stdout)["result"]
        assert unloaded_body["loaded"] is False, unloaded_body
        assert unloaded_body["thread_status"] == "notLoaded", unloaded_body
        assert unloaded_body["can_accept_direct_input"] is None
        assert unloaded_body["active"] is False
        assert unloaded_body["active_turn"] is None
        assert unloaded_body["latest_turn"] is None

        loaded_after = run_cli(
            ["codex", "app-server", "session", "loaded", "--socket", str(sock_path2)],
            env=env,
            cwd=proj,
        )
        assert loaded_after.returncode == 0, loaded_after.stderr
        assert json.loads(loaded_after.stdout)["result"]["threads"] == []
    finally:
        daemon_proc2.send_signal(signal.SIGTERM)
        try:
            daemon_proc2.wait(5)
        except subprocess.TimeoutExpired:
            daemon_proc2.kill()
            daemon_proc2.wait()

# 2. Version gating rejects mismatched Codex CLI revision before connecting.
with tempfile.TemporaryDirectory(prefix="harnctl-cxst-ver-") as tmp:
    work = Path(tmp).resolve()
    fake = work / "codex"
    fake.write_text("#!/bin/sh\necho 'codex-cli 0.178.0'\n", encoding="utf-8")
    fake.chmod(0o700)
    env = dict(PATH=str(work), HOME=str(work), CODEX_HOME=str(work))
    gated = run_cli(
        ["codex", "app-server", "turn", "status", "--socket", str(work / "missing.sock"), "--thread", "t1"],
        env=env,
        cwd=work,
    )
    assert gated.returncode != 0 and not gated.stdout
    assert "unsupported Codex revision" in gated.stderr, gated.stderr

print("Codex isolated daemon read-only active turn status inspection passed.")
