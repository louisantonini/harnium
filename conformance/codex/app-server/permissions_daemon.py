"""Scoped Codex live permissions approval one-time turn-scoped verification over an owned temporary isolated daemon."""

MEMBERS = ['protocol.approval.permissions']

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


def request_permissions_events(call_id: str, reason: str, response_id: str):
    args = json.dumps(
        {
            "reason": reason,
            "permissions": {
                "file_system": {
                    "write": ["."],
                }
            },
        }
    )
    return [
        {"type": "response.created", "response": {"id": response_id}},
        {
            "type": "response.output_item.done",
            "item": {
                "type": "function_call",
                "call_id": call_id,
                "name": "request_permissions",
                "arguments": args,
            },
        },
        {
            "type": "response.completed",
            "response": {
                "id": response_id,
                "usage": {
                    "input_tokens": 10,
                    "input_tokens_details": None,
                    "output_tokens": 5,
                    "output_tokens_details": None,
                    "total_tokens": 15,
                },
            },
        },
    ]


class ScriptedResponsesServer:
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
                    events = server._plan.pop(0) if server._plan else fx_mod.text_response("fallback-ok")

                payload = fx_mod.encode_sse(events)
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Cache-Control", "no-cache")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)
                self.wfile.flush()

        self._httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._httpd.daemon_threads = True
        self._thread = threading.Thread(target=self._httpd.serve_forever, daemon=True)
        self._thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        if self._httpd is not None:
            self._httpd.shutdown()
            self._httpd.server_close()
        if self._thread is not None:
            self._thread.join(timeout=5)


class UnixWsClient:
    def __init__(self, sock_path: Path):
        self._sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._sock.settimeout(15)
        self._sock.connect(str(sock_path))
        key = base64.b64encode(os.urandom(16)).decode("ascii")
        handshake = (
            "GET / HTTP/1.1\r\n"
            "Host: localhost\r\n"
            "Upgrade: websocket\r\n"
            "Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\n"
            "Sec-WebSocket-Version: 13\r\n\r\n"
        ).encode("ascii")
        self._sock.sendall(handshake)
        buf = b""
        while b"\r\n\r\n" not in buf:
            chunk = self._sock.recv(4096)
            if not chunk:
                raise RuntimeError("EOF during WS handshake")
            buf += chunk
        header, self._buf = buf.split(b"\r\n\r\n", 1)
        if b"101 " not in header.splitlines()[0]:
            raise RuntimeError(f"WS handshake failed: {header!r}")
        self._next_id = 1
        self._messages = []

    def _read_exact(self, n: int) -> bytes:
        while len(self._buf) < n:
            chunk = self._sock.recv(4096)
            if not chunk:
                raise RuntimeError("EOF on WS stream")
            self._buf += chunk
        out, self._buf = self._buf[:n], self._buf[n:]
        return out

    def _send_frame(self, opcode: int, data: bytes):
        mask = os.urandom(4)
        header = bytearray([0x80 | opcode])
        n = len(data)
        if n < 126:
            header.append(0x80 | n)
        elif n < 65536:
            header.append(0x80 | 126)
            header.extend(struct.pack("!H", n))
        else:
            header.append(0x80 | 127)
            header.extend(struct.pack("!Q", n))
        header.extend(mask)
        masked = bytes(b ^ mask[i % 4] for i, b in enumerate(data))
        self._sock.sendall(bytes(header) + masked)

    def send_json(self, obj):
        self._send_frame(0x1, json.dumps(obj).encode("utf-8"))

    def _recv(self):
        while True:
            b0, b1 = self._read_exact(2)
            opcode = b0 & 0x0F
            masked = (b1 & 0x80) != 0
            length = b1 & 0x7F
            if length == 126:
                length = struct.unpack("!H", self._read_exact(2))[0]
            elif length == 127:
                length = struct.unpack("!Q", self._read_exact(8))[0]
            mask = self._read_exact(4) if masked else None
            payload = self._read_exact(length)
            if mask is not None:
                payload = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
            if opcode == 0x9:
                self._send_frame(0xA, payload)
                continue
            if opcode == 0xA:
                continue
            if opcode == 0x8:
                raise RuntimeError("WS closed by daemon")
            if opcode == 0x1:
                return json.loads(payload.decode("utf-8"))

    def call(self, method: str, params=None):
        req_id = self._next_id
        self._next_id += 1
        req = {"id": req_id, "method": method}
        if params is not None:
            req["params"] = params
        self.send_json(req)
        while True:
            msg = self._recv()
            if msg.get("id") == req_id and "method" not in msg:
                if "error" in msg:
                    raise RuntimeError(f"RPC error for {method}: {msg['error']}")
                return msg.get("result")
            self._messages.append(msg)

    def notify(self, method: str, params=None):
        msg = {"method": method}
        if params is not None:
            msg["params"] = params
        self.send_json(msg)

    def wait_for(self, predicate, timeout=15.0):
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


with tempfile.TemporaryDirectory(prefix="harnctl-cxperm-") as tmp:
    root = Path(tmp).resolve()
    home = root / "home"
    codex_home = root / "codex_home"
    proj = root / "proj"
    sock_dir = root / "sock"
    tmpdir = root / "tmp"
    for p in (home, codex_home, proj, sock_dir, tmpdir):
        p.mkdir(mode=0o700)

    plan = [
        # Turn 1: request_permissions for project write -> granted one-time turn-scoped.
        request_permissions_events("call_perm_1", "Allow temporary write to workspace", "resp_p1a"),
        fx_mod.text_response("perm-granted-ok", response_id="resp_p1b", item_id="msg_p1b"),
        # Turn 2: request_permissions again -> must prompt again (not persisted) -> declined.
        request_permissions_events("call_perm_2", "Allow second temporary write", "resp_p2a"),
        fx_mod.text_response("perm-declined-ok", response_id="resp_p2b", item_id="msg_p2b"),
    ]

    with ScriptedResponsesServer(plan) as server:
        (codex_home / "config.toml").write_text(
            f"""
model_provider = "local_mock"
model = "{fx_mod.DEFAULT_MODEL}"
approval_policy = "on-request"
sandbox_mode = "read-only"
check_for_update_on_startup = false
cli_auth_credentials_store = "ephemeral"
chatgpt_base_url = "{server.url}/backend-api"

[features]
plugins = false
request_permissions_tool = true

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

        trace_file = trace_arg if trace_arg is not None else root / "trace.jsonl"
        if not trace_file.exists():
            trace_file.touch(mode=0o600)

        sock_path = sock_dir / "daemon.sock"
        daemon_proc = subprocess.Popen(
            ["codex", "app-server", "--listen", f"unix://{sock_path}"],
            cwd=proj,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        try:
            deadline = time.monotonic() + 15.0
            while not sock_path.exists():
                if daemon_proc.poll() is not None:
                    raise RuntimeError(f"daemon exited early: {daemon_proc.stderr.read()}")
                if time.monotonic() > deadline:
                    raise TimeoutError("timed out waiting for daemon socket")
                time.sleep(0.05)

            driver = UnixWsClient(sock_path)
            try:
                driver.call(
                    "initialize",
                    {
                        "clientInfo": {"name": "harnctl-test-driver", "version": "0.0.0"},
                        "capabilities": {"experimentalApi": False},
                    },
                )
                driver.notify("initialized")
                started = driver.call(
                    "thread/start",
                    {
                        "cwd": str(proj),
                        "approvalPolicy": "on-request",
                        "sandbox": "read-only",
                    },
                )
                thread_id = started["thread"]["id"]

                # Turn 1: trigger real item/permissions/requestApproval.
                t1 = driver.call(
                    "turn/start",
                    {
                        "threadId": thread_id,
                        "input": [
                            {
                                "type": "text",
                                "text": "request write permission",
                                "text_elements": [],
                            }
                        ],
                    },
                )
                turn1_id = t1["turn"]["id"]
                sr1 = driver.wait_for(
                    lambda m: m.get("method") == "item/permissions/requestApproval"
                )
                assert sr1["params"]["threadId"] == thread_id
                assert sr1["params"]["turnId"] == turn1_id
                req1_id = sr1["id"]
                item1_id = sr1["params"]["itemId"]

                # Missing --attach must fail closed.
                no_attach = run_cli(
                    [
                        "codex",
                        "app-server",
                        "approval",
                        "permissions",
                        "--socket",
                        str(sock_path),
                        "--thread",
                        thread_id,
                        "--request-id",
                        str(req1_id),
                        "--turn",
                        turn1_id,
                        "--item",
                        item1_id,
                        "--decision",
                        "grant",
                    ],
                    env=env,
                    cwd=proj,
                )
                assert no_attach.returncode != 0 and not no_attach.stdout

                # Wrong turn ID must fail closed without resolving.
                bad_turn = run_cli(
                    [
                        "codex",
                        "app-server",
                        "approval",
                        "permissions",
                        "--socket",
                        str(sock_path),
                        "--thread",
                        thread_id,
                        "--attach",
                        "--request-id",
                        str(req1_id),
                        "--turn",
                        "wrong_turn",
                        "--item",
                        item1_id,
                        "--decision",
                        "grant",
                    ],
                    env=env,
                    cwd=proj,
                )
                assert bad_turn.returncode != 0 and not bad_turn.stdout

                # Wrong digest must fail closed without resolving.
                bad_sha = run_cli(
                    [
                        "codex",
                        "app-server",
                        "approval",
                        "permissions",
                        "--socket",
                        str(sock_path),
                        "--thread",
                        thread_id,
                        "--attach",
                        "--request-id",
                        str(req1_id),
                        "--turn",
                        turn1_id,
                        "--item",
                        item1_id,
                        "--payload-sha256",
                        "0" * 64,
                        "--decision",
                        "grant",
                    ],
                    env=env,
                    cwd=proj,
                )
                assert bad_sha.returncode != 0 and not bad_sha.stdout

                # Guarded one-time turn-scoped grant resolves Turn 1.
                dec1 = run_cli(
                    [
                        "codex",
                        f"--trace={trace_file}",
                        "app-server",
                        "approval",
                        "permissions",
                        "--socket",
                        str(sock_path),
                        "--thread",
                        thread_id,
                        "--attach",
                        "--request-id",
                        str(req1_id),
                        "--turn",
                        turn1_id,
                        "--item",
                        item1_id,
                        "--decision",
                        "grant",
                    ],
                    env=env,
                    cwd=proj,
                )
                assert dec1.returncode == 0, (dec1.stderr, dec1.stdout)
                d1 = json.loads(dec1.stdout)
                assert d1["meta"] == dict(
                    harness="codex",
                    namespace="app-server", binding="protocol.approval.permissions",
                    implementation="daemon",
                    outcome="dispatched",
                )
                assert d1["result"]["thread_id"] == thread_id
                assert d1["result"]["turn_id"] == turn1_id
                assert d1["result"]["item_id"] == item1_id
                assert d1["result"]["request_id"] == req1_id
                assert d1["result"]["decision"] == "grant"
                assert d1["result"]["scope"] == "turn"
                assert d1["result"]["resolved"] is True
                assert d1["result"]["granted_permissions"]["fileSystem"]["write"] == [str(proj)]

                done1 = driver.wait_for(
                    lambda m: m.get("method") == "turn/completed"
                    and (m.get("params") or {}).get("turn", {}).get("id") == turn1_id
                )
                assert done1["params"]["turn"]["status"] == "completed"
                assert len(server.requests) == 2
                turn1_followup = server.requests[1].raw_body.decode("utf-8")
                assert str(proj) in turn1_followup, turn1_followup
                assert "session" not in d1["result"]["scope"]

                # Turn 2: request permissions again (must prompt again, proving turn-scoped only) and decline.
                t2 = driver.call(
                    "turn/start",
                    {
                        "threadId": thread_id,
                        "input": [
                            {
                                "type": "text",
                                "text": "request write permission again",
                                "text_elements": [],
                            }
                        ],
                    },
                )
                turn2_id = t2["turn"]["id"]
                sr2 = driver.wait_for(
                    lambda m: m.get("method") == "item/permissions/requestApproval"
                )
                assert sr2["params"]["threadId"] == thread_id
                assert sr2["params"]["turnId"] == turn2_id
                req2_id = sr2["id"]
                item2_id = sr2["params"]["itemId"]

                dec2 = run_cli(
                    [
                        "codex",
                        f"--trace={trace_file}",
                        "app-server",
                        "approval",
                        "permissions",
                        "--socket",
                        str(sock_path),
                        "--thread",
                        thread_id,
                        "--attach",
                        "--request-id",
                        str(req2_id),
                        "--turn",
                        turn2_id,
                        "--item",
                        item2_id,
                        "--decision",
                        "decline",
                    ],
                    env=env,
                    cwd=proj,
                )
                assert dec2.returncode == 0, (dec2.stderr, dec2.stdout)
                d2 = json.loads(dec2.stdout)
                assert d2["meta"] == dict(
                    harness="codex",
                    namespace="app-server", binding="protocol.approval.permissions",
                    implementation="daemon",
                    outcome="dispatched",
                )
                assert d2["result"]["decision"] == "decline"
                assert d2["result"]["scope"] == "turn"
                assert d2["result"]["granted_permissions"] == {}
                assert d2["result"]["resolved"] is True

                done2 = driver.wait_for(
                    lambda m: m.get("method") == "turn/completed"
                    and (m.get("params") or {}).get("turn", {}).get("id") == turn2_id
                )
                assert done2["params"]["turn"]["status"] == "completed"
                assert len(server.requests) == 4
            finally:
                driver.close()

            trace_lines = [
                json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()
            ]
            assert (
                dict(
                    harness="codex",
                    namespace="app-server", binding="protocol.approval.permissions",
                    implementation="daemon",
                    outcome="dispatched",
                )
                in trace_lines
            ), trace_lines
            assert not server.unexpected, server.unexpected
        finally:
            daemon_proc.send_signal(signal.SIGTERM)
            try:
                daemon_proc.wait(5)
            except subprocess.TimeoutExpired:
                daemon_proc.kill()
                daemon_proc.wait()

print("Codex isolated daemon permissions approval one-time turn-scoped verification passed.")
