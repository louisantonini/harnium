"""Scoped Codex continuous live turn event streaming verification over an owned temporary isolated daemon."""

MEMBERS = ['protocol.turn.events.stream']

import base64
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import select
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


class StagedResponsesServer:
    """Local loopback Responses SSE server supporting multi-stage gating for live stream tests."""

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
                    stages = [(fx_mod.text_response("fallback-ok"), None)]
                else:
                    stages = step["stages"]

                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Cache-Control", "no-cache")
                self.send_header("Connection", "close")
                self.end_headers()
                try:
                    for events, gate in stages:
                        if events:
                            self.wfile.write(fx_mod.encode_sse(events))
                            self.wfile.flush()
                        if gate is not None:
                            gate.wait(timeout=15.0)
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
        self.call("initialize", {"clientInfo": {"name": "codex-events-stream-test", "version": "0.1.0"}})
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

    def wait_for_notification(self, predicate, timeout: float = 10.0) -> dict:
        deadline = time.monotonic() + timeout
        while True:
            for idx, notif in enumerate(self._notifications):
                if predicate(notif):
                    self._notifications.pop(idx)
                    return notif
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError("timed out waiting for expected daemon notification")
            self._sock.settimeout(min(remaining, 1.0))
            try:
                msg = self._recv()
            except socket.timeout:
                continue
            if "method" in msg and "id" not in msg:
                self._notifications.append(msg)

    def wait_for_turn_event(self, method: str, thread_id: str, turn_id: str, timeout: float = 10.0) -> str:
        def match(notif):
            if notif.get("method") != method:
                return False
            params = notif.get("params") or {}
            turn = params.get("turn") or {}
            return params.get("threadId") == thread_id and turn.get("id") == turn_id

        notif = self.wait_for_notification(match, timeout=timeout)
        return (notif.get("params") or {}).get("turn", {}).get("status")

    def close(self):
        self._sock.close()


def read_ndjson_line_with_timeout(pipe, timeout: float = 10.0) -> str:
    ready, _, _ = select.select([pipe], [], [], timeout)
    if not ready:
        raise TimeoutError("timed out waiting for streamed NDJSON line on stdout")
    line = pipe.readline()
    if not line:
        raise EOFError("unexpected EOF on streamed stdout")
    return line


turn1_gate_mid = threading.Event()
turn1_gate_end = threading.Event()
turn2_gate = threading.Event()
turn3_gate = threading.Event()

plan = [
    {
        "stages": [
            (
                [
                    fx_mod.ev_response_created("resp_s1"),
                    fx_mod.ev_message_item_added("msg_s1", ""),
                    fx_mod.ev_output_text_delta("first-"),
                ],
                turn1_gate_mid,
            ),
            ([fx_mod.ev_output_text_delta("second")], turn1_gate_end),
            (
                [
                    fx_mod.ev_assistant_message("first-second", "msg_s1"),
                    fx_mod.ev_completed("resp_s1"),
                ],
                None,
            ),
        ]
    },
    {
        "stages": [
            (
                [
                    fx_mod.ev_response_created("resp_s2"),
                    fx_mod.ev_message_item_added("msg_s2", ""),
                    fx_mod.ev_output_text_delta("interrupt-me"),
                ],
                turn2_gate,
            ),
            (
                [
                    fx_mod.ev_assistant_message("interrupt-me", "msg_s2"),
                    fx_mod.ev_completed("resp_s2"),
                ],
                None,
            ),
        ]
    },
    {
        "stages": [
            (
                [
                    fx_mod.ev_response_created("resp_s3"),
                    fx_mod.ev_message_item_added("msg_s3", ""),
                    fx_mod.ev_output_text_delta("disconnect-me"),
                ],
                turn3_gate,
            ),
            (
                [
                    fx_mod.ev_assistant_message("disconnect-me", "msg_s3"),
                    fx_mod.ev_completed("resp_s3"),
                ],
                None,
            ),
        ]
    },
]

with StagedResponsesServer(plan) as server, tempfile.TemporaryDirectory(prefix="harnctl-cxevs-") as tmp:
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

    # 1. Help & bindings discovery.
    help_res = run_cli(["codex", "app-server", "turn", "events", "stream", "--help"], env=env, cwd=proj)
    assert help_res.returncode == 0, help_res.stderr
    assert "Usage: harnctl codex app-server turn events stream" in help_res.stdout
    for opt in ("--socket <PATH>", "--thread <THREAD_ID>", "--turn <TURN_ID>", "--timeout-ms <MS>"):
        assert opt in help_res.stdout, f"missing {opt} in {help_res.stdout}"
    assert not help_res.stderr

    caps_res = run_cli(["codex", "bindings"], env=env, cwd=proj)
    assert caps_res.returncode == 0, caps_res.stderr
    caps = json.loads(caps_res.stdout)["result"]
    entry = caps["interfaces"]["app-server"]["protocol.turn.events.stream"]
    assert entry["implemented"] is True, entry
    assert entry["available"] is None, entry
    assert entry["requires_instance"] is True, entry
    assert entry["command"] == "app-server turn events stream", entry
    assert entry["contract"]["effect"] == "observe", entry
    assert entry["contract"]["output"]["mode"] == "ndjson", entry
    assert caps["commands"]["app-server turn events stream"] == "protocol.turn.events.stream"

    # Missing socket fails cleanly without auto-starting a daemon.
    missing_sock = sock_dir / "missing.sock"
    missing_res = run_cli(
        ["codex", "app-server", "turn", "events", "stream", "--socket", str(missing_sock), "--thread", "t1", "--turn", "turn-1"],
        env=env,
        cwd=proj,
    )
    assert missing_res.returncode != 0 and not missing_res.stdout
    assert not missing_sock.exists() and not missing_sock.is_symlink()

    # 2. Start real isolated Codex daemon.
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
    disc_trace_file = root / "disconnect_trace.jsonl"
    disc_trace_file.touch(mode=0o600)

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
            thread_id = driver.call("thread/start", {"cwd": str(proj), "ephemeral": False})["thread"]["id"]

            # 2a. Start Turn 1 held at stage 1 (after "first-" delta).
            turn1_id = driver.call(
                "turn/start",
                {"threadId": thread_id, "input": [{"type": "text", "text": "stream hello"}]},
            )["turn"]["id"]
            driver.wait_for_turn_event("turn/started", thread_id, turn1_id, timeout=10.0)
            driver.wait_for_notification(
                lambda n: n.get("method") == "item/agentMessage/delta"
                and (n.get("params") or {}).get("threadId") == thread_id
                and (n.get("params") or {}).get("turnId") == turn1_id
                and (n.get("params") or {}).get("delta") == "first-",
                timeout=10.0,
            )

            # Wrong turn ID must fail closed without hanging while turn1 is active.
            wrong_turn = run_cli(
                [
                    "codex",
                    "app-server",
                    "turn",
                    "events",
                    "stream",
                    "--socket",
                    str(sock_path),
                    "--thread",
                    thread_id,
                    "--turn",
                    "turn-does-not-exist",
                ],
                env=env,
                cwd=proj,
                timeout=10,
            )
            assert wrong_turn.returncode != 0 and not wrong_turn.stdout, wrong_turn.stderr

            # Attach continuous stream to active turn1.
            stream_proc = subprocess.Popen(
                [
                    binary,
                    "codex",
                    f"--trace={trace_file}",
                    "app-server",
                    "turn",
                    "events",
                    "stream",
                    "--socket",
                    str(sock_path),
                    "--thread",
                    thread_id,
                    "--turn",
                    turn1_id,
                ],
                cwd=proj,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            try:
                time.sleep(0.35)
                turn1_gate_mid.set()

                streamed_before_end = []
                saw_second = False
                dl = time.monotonic() + 10.0
                while time.monotonic() < dl:
                    raw_line = read_ndjson_line_with_timeout(stream_proc.stdout, timeout=max(0.5, dl - time.monotonic()))
                    rec = json.loads(raw_line)
                    streamed_before_end.append(rec)
                    assert rec["meta"] == {
                        "harness": "codex",
                        "namespace": "app-server", "binding": "protocol.turn.events.stream",
                        "implementation": "daemon",
                        "outcome": "observed",
                    }, rec["meta"]
                    ev = rec["result"]
                    if ev["method"] == "item/agentMessage/delta" and ev["delta"] == "second":
                        saw_second = True
                        break
                assert saw_second, f"did not receive live second delta before completion: {streamed_before_end}"
                assert stream_proc.poll() is None, "stream exited before terminal turn/completed"

                # Release terminal completion and read remaining lines.
                turn1_gate_end.set()
                rest_lines = [json.loads(l) for l in stream_proc.stdout.read().splitlines() if l.strip()]
                stderr = stream_proc.stderr.read()
                assert stream_proc.wait(timeout=15) == 0, f"turn events stream failed: {stderr}"
                assert not stderr, stderr

                all_records = streamed_before_end + rest_lines
                events = [r["result"] for r in all_records]
                assert [e["seq"] for e in events] == list(range(1, len(events) + 1)), events
                assert all(e["thread_id"] == thread_id and e["turn_id"] == turn1_id for e in events), events
                assert events[-1]["method"] == "turn/completed", events
                assert events[-1]["status"] == "completed", events[-1]
            finally:
                turn1_gate_mid.set()
                turn1_gate_end.set()
                if stream_proc.poll() is None:
                    stream_proc.kill()
                    stream_proc.wait(timeout=5)

            driver.wait_for_turn_event("turn/completed", thread_id, turn1_id, timeout=10.0)

            # 2b. Completed turn / idle thread must fail closed immediately without hanging.
            completed_res = run_cli(
                [
                    "codex",
                    "app-server",
                    "turn",
                    "events",
                    "stream",
                    "--socket",
                    str(sock_path),
                    "--thread",
                    thread_id,
                    "--turn",
                    turn1_id,
                ],
                env=env,
                cwd=proj,
                timeout=10,
            )
            assert completed_res.returncode != 0 and not completed_res.stdout, completed_res.stderr

            # Unknown / unloaded thread fails closed and never mutates loaded threads.
            before_loaded = driver.call("thread/loaded/list", {})["data"]
            unknown_res = run_cli(
                [
                    "codex",
                    "app-server",
                    "turn",
                    "events",
                    "stream",
                    "--socket",
                    str(sock_path),
                    "--thread",
                    "00000000-0000-0000-0000-000000000000",
                    "--turn",
                    "turn-1",
                ],
                env=env,
                cwd=proj,
                timeout=10,
            )
            assert unknown_res.returncode != 0 and not unknown_res.stdout
            assert driver.call("thread/loaded/list", {})["data"] == before_loaded

            # 2c. Interrupted turn reaches terminal turn/completed(status="interrupted").
            turn2_id = driver.call(
                "turn/start",
                {"threadId": thread_id, "input": [{"type": "text", "text": "interrupt test"}]},
            )["turn"]["id"]
            driver.wait_for_turn_event("turn/started", thread_id, turn2_id, timeout=10.0)
            driver.wait_for_notification(
                lambda n: n.get("method") == "item/agentMessage/delta"
                and (n.get("params") or {}).get("threadId") == thread_id
                and (n.get("params") or {}).get("turnId") == turn2_id,
                timeout=10.0,
            )

            int_proc = subprocess.Popen(
                [
                    binary,
                    "codex",
                    "app-server",
                    "turn",
                    "events",
                    "stream",
                    "--socket",
                    str(sock_path),
                    "--thread",
                    thread_id,
                    "--turn",
                    turn2_id,
                ],
                cwd=proj,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            try:
                time.sleep(0.35)
                driver.call("turn/interrupt", {"threadId": thread_id, "turnId": turn2_id})
                int_out, int_err = int_proc.communicate(timeout=15)
                assert int_proc.returncode == 0, int_err
                int_events = [json.loads(l)["result"] for l in int_out.splitlines() if l.strip()]
                assert int_events and int_events[-1]["method"] == "turn/completed", int_events
                assert int_events[-1]["status"] == "interrupted", int_events[-1]
            finally:
                turn2_gate.set()
                if int_proc.poll() is None:
                    int_proc.kill()
                    int_proc.wait(timeout=5)
            driver.wait_for_turn_event("turn/completed", thread_id, turn2_id, timeout=10.0)

            # 2d. Mid-turn daemon disconnect fails closed promptly without hanging.
            turn3_id = driver.call(
                "turn/start",
                {"threadId": thread_id, "input": [{"type": "text", "text": "disconnect test"}]},
            )["turn"]["id"]
            driver.wait_for_turn_event("turn/started", thread_id, turn3_id, timeout=10.0)
            driver.wait_for_notification(
                lambda n: n.get("method") == "item/agentMessage/delta"
                and (n.get("params") or {}).get("threadId") == thread_id
                and (n.get("params") or {}).get("turnId") == turn3_id,
                timeout=10.0,
            )

            disc_proc = subprocess.Popen(
                [
                    binary,
                    "codex",
                    f"--trace={disc_trace_file}",
                    "app-server",
                    "turn",
                    "events",
                    "stream",
                    "--socket",
                    str(sock_path),
                    "--thread",
                    thread_id,
                    "--turn",
                    turn3_id,
                ],
                cwd=proj,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            try:
                time.sleep(0.35)
                daemon_proc.kill()
                daemon_proc.wait(timeout=5)
                disc_out, disc_err = disc_proc.communicate(timeout=10)
                assert disc_proc.returncode != 0, f"expected non-zero on disconnect, stdout={disc_out!r}"
                assert disc_err.strip(), "expected disconnect diagnostic on stderr"
            finally:
                turn3_gate.set()
                if disc_proc.poll() is None:
                    disc_proc.kill()
                    disc_proc.wait(timeout=5)
        finally:
            turn1_gate_mid.set()
            turn1_gate_end.set()
            turn2_gate.set()
            turn3_gate.set()
            driver.close()
    finally:
        turn1_gate_mid.set()
        turn1_gate_end.set()
        turn2_gate.set()
        turn3_gate.set()
        if daemon_proc.poll() is None:
            daemon_proc.send_signal(signal.SIGTERM)
            try:
                daemon_proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                daemon_proc.kill()
                daemon_proc.wait(timeout=5)

    assert not server.unexpected, f"unexpected HTTP requests: {server.unexpected}"
    trace_records = [json.loads(l) for l in trace_file.read_text(encoding="utf-8").splitlines() if l.strip()]
    assert {
        "harness": "codex",
        "namespace": "app-server", "binding": "protocol.turn.events.stream",
        "implementation": "daemon",
        "outcome": "streamed",
    } in trace_records, trace_records
    disc_records = [json.loads(l) for l in disc_trace_file.read_text(encoding="utf-8").splitlines() if l.strip()]
    assert {
        "harness": "codex",
        "namespace": "app-server", "binding": "protocol.turn.events.stream",
        "implementation": "daemon",
        "outcome": "unknown",
    } in disc_records, disc_records

print("codex_events_stream.py passed")
