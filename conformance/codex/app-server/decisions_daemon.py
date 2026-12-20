"""Scoped Codex live ordinary approval observe and once-only decision verification over an owned temporary isolated daemon."""

MEMBERS = ['protocol.approval.command', 'protocol.approval.file_change', 'protocol.approval.pending']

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


def exec_command_events(call_id: str, cmd: str, workdir: str, response_id: str, escalated: bool = False):
    payload = {"cmd": cmd, "workdir": workdir, "yield_time_ms": 1000}
    if escalated:
        payload["sandbox_permissions"] = "require_escalated"
        payload["justification"] = "Test harmless approval request."
    args = json.dumps(payload)
    return [
        {"type": "response.created", "response": {"id": response_id}},
        {
            "type": "response.output_item.done",
            "item": {
                "type": "function_call",
                "call_id": call_id,
                "name": "exec_command",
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
        self._messages = []
        self.call("initialize", {"clientInfo": {"name": "codex-dec-test", "version": "0.1.0"}})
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
            self._messages.append(reply)

    def wait_for(self, predicate, timeout: float = 10.0) -> dict:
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


with tempfile.TemporaryDirectory(prefix="harnctl-cxdec-") as tmp:
    root = Path(tmp).resolve()
    home = root / "home"
    codex_home = root / "codex_home"
    proj = root / "proj"
    sock_dir = root / "sock"
    tmpdir = root / "tmp"
    for p in (home, codex_home, proj, sock_dir, tmpdir):
        p.mkdir(mode=0o700)

    patch_cmd = (
        "apply_patch <<'EOF'\n"
        "*** Begin Patch\n"
        "*** Add File: harmless_note.txt\n"
        "+hello from test\n"
        "*** End Patch\n"
        "EOF"
    )
    plan = [
        # Turn 1: harmless command requiring approval under approval_policy = "on-request".
        exec_command_events(
            "call_cmd_1", "/bin/sh -c 'echo HARMLESS_CMD_OK'", str(proj), "resp_d1a", escalated=True
        ),
        fx_mod.text_response("cmd-approved-ok", response_id="resp_d1b", item_id="msg_d1b"),
        # Turn 2: harmless file change requiring approval under read-only sandbox + on-request.
        exec_command_events("call_fc_1", patch_cmd, str(proj), "resp_d2a"),
        fx_mod.text_response("fc-declined-ok", response_id="resp_d2b", item_id="msg_d2b"),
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
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
        )
        try:
            deadline = time.monotonic() + 10.0
            while time.monotonic() < deadline and not sock_path.exists():
                if daemon_proc.poll() is not None:
                    err = daemon_proc.stderr.read().decode("utf-8", errors="replace")
                    raise RuntimeError(f"daemon exited early: {daemon_proc.returncode} {err}")
                time.sleep(0.05)
            assert sock_path.exists()

            driver = LocalDaemonWs(sock_path)
            try:
                thread_id = driver.call(
                    "thread/start",
                    {
                        "cwd": str(proj),
                        "model": fx_mod.DEFAULT_MODEL,
                        "approvalPolicy": "on-request",
                        "sandbox": "read-only",
                    },
                )["thread"]["id"]
                assert thread_id

                # Turn 1: ordinary command execution approval.
                t1 = driver.call(
                    "turn/start",
                    {
                        "threadId": thread_id,
                        "input": [{"type": "text", "text": "run harmless echo", "text_elements": []}],
                    },
                )
                turn1_id = t1["turn"]["id"]
                sr1 = driver.wait_for(
                    lambda m: m.get("method") == "item/commandExecution/requestApproval"
                )
                assert sr1["params"]["threadId"] == thread_id

                pend1 = run_cli(
                    [
                        "codex",
                        f"--trace={trace_file}",
                        "app-server",
                        "approval",
                        "pending",
                        "--socket",
                        str(sock_path),
                        "--thread",
                        thread_id,
                        "--attach",
                    ],
                    env=env,
                    cwd=proj,
                )
                assert pend1.returncode == 0, (pend1.stderr, pend1.stdout)
                p1 = json.loads(pend1.stdout)
                assert p1["meta"]["outcome"] == "observed"
                reqs1 = p1["result"]["requests"]
                assert len(reqs1) == 1, reqs1
                assert reqs1[0]["kind"] == "command_execution"
                req1_id = reqs1[0]["request_id"]
                req1_sha = reqs1[0]["payload_sha256"]
                assert req1_id == sr1["id"]

                # Wrong payload digest fails closed without answering.
                bad_sha = run_cli(
                    [
                        "codex",
                        "app-server",
                        "approval",
                        "command",
                        "--socket",
                        str(sock_path),
                        "--thread",
                        thread_id,
                        "--attach",
                        "--request-id",
                        str(req1_id),
                        "--payload-sha256",
                        "0" * 64,
                        "--decision",
                        "accept",
                    ],
                    env=env,
                    cwd=proj,
                )
                assert bad_sha.returncode != 0 and not bad_sha.stdout

                # Once-only accept resolves command approval and completes Turn 1.
                dec1 = run_cli(
                    [
                        "codex",
                        f"--trace={trace_file}",
                        "app-server",
                        "approval",
                        "command",
                        "--socket",
                        str(sock_path),
                        "--thread",
                        thread_id,
                        "--attach",
                        "--request-id",
                        str(req1_id),
                        "--payload-sha256",
                        req1_sha,
                        "--decision",
                        "accept",
                    ],
                    env=env,
                    cwd=proj,
                )
                assert dec1.returncode == 0, (dec1.stderr, dec1.stdout)
                d1 = json.loads(dec1.stdout)
                assert d1["meta"] == dict(
                    harness="codex",
                    namespace="app-server", binding="protocol.approval.command",
                    implementation="daemon",
                    outcome="dispatched",
                )
                assert d1["result"]["decision"] == "accept"
                assert d1["result"]["resolved"] is True

                done1 = driver.wait_for(
                    lambda m: m.get("method") == "turn/completed"
                    and (m.get("params") or {}).get("turn", {}).get("id") == turn1_id
                )
                assert done1["params"]["turn"]["status"] == "completed"
                assert len(server.requests) == 2
                assert "HARMLESS_CMD_OK" in server.requests[1].raw_body.decode("utf-8")

                # Turn 2: ordinary file-change approval (harmless new file, declined once-only).
                t2 = driver.call(
                    "turn/start",
                    {
                        "threadId": thread_id,
                        "input": [{"type": "text", "text": "write harmless note", "text_elements": []}],
                    },
                )
                turn2_id = t2["turn"]["id"]
                sr2 = driver.wait_for(
                    lambda m: m.get("method") == "item/fileChange/requestApproval"
                )
                assert sr2["params"]["threadId"] == thread_id

                # Disconnect the initiating client with the file approval still pending.
                driver.close()
                status = run_cli(
                    ["codex", "app-server", "turn", "status", "--socket", str(sock_path), "--thread", thread_id],
                    env=env, cwd=proj,
                )
                assert status.returncode == 0, status.stderr
                active = json.loads(status.stdout)["result"]
                assert active["active_turn"]["id"] == turn2_id
                assert "waitingOnApproval" in active["active_flags"]

                pend2 = run_cli(
                    [
                        "codex",
                        "app-server",
                        "approval",
                        "pending",
                        "--socket",
                        str(sock_path),
                        "--thread",
                        thread_id,
                        "--attach",
                    ],
                    env=env,
                    cwd=proj,
                )
                assert pend2.returncode == 0, (pend2.stderr, pend2.stdout)
                reqs2 = json.loads(pend2.stdout)["result"]["requests"]
                assert len(reqs2) == 1, reqs2
                assert reqs2[0]["kind"] == "file_change"
                req2_id = reqs2[0]["request_id"]
                req2_sha = reqs2[0]["payload_sha256"]
                assert req2_id == sr2["id"]

                # Reconnect an observer to verify that the same turn ends after the decision.
                driver = LocalDaemonWs(sock_path)
                driver.call("thread/resume", {"threadId": thread_id, "excludeTurns": True})

                # Kind mismatch: approval command MUST reject a file_change request.
                wrong_kind = run_cli(
                    [
                        "codex",
                        "app-server",
                        "approval",
                        "command",
                        "--socket",
                        str(sock_path),
                        "--thread",
                        thread_id,
                        "--attach",
                        "--request-id",
                        str(req2_id),
                        "--payload-sha256",
                        req2_sha,
                        "--decision",
                        "decline",
                    ],
                    env=env,
                    cwd=proj,
                )
                assert wrong_kind.returncode != 0 and not wrong_kind.stdout
                assert "expected `command_execution`" in wrong_kind.stderr

                # Once-only decline resolves file-change approval without creating the file.
                dec2 = run_cli(
                    [
                        "codex",
                        f"--trace={trace_file}",
                        "app-server",
                        "approval",
                        "file-change",
                        "--socket",
                        str(sock_path),
                        "--thread",
                        thread_id,
                        "--attach",
                        "--request-id",
                        str(req2_id),
                        "--payload-sha256",
                        req2_sha,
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
                    namespace="app-server", binding="protocol.approval.file_change",
                    implementation="daemon",
                    outcome="dispatched",
                )
                assert d2["result"]["decision"] == "decline"
                assert d2["result"]["resolved"] is True

                done2 = driver.wait_for(
                    lambda m: m.get("method") == "turn/completed"
                    and (m.get("params") or {}).get("turn", {}).get("id") == turn2_id
                )
                assert done2["params"]["turn"]["status"] == "completed"
                assert not (proj / "harmless_note.txt").exists()
            finally:
                driver.close()

            trace_lines = [
                json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()
            ]
            for cap, outcome in (
                ("protocol.approval.pending", "observed"),
                ("protocol.approval.command", "dispatched"),
                ("protocol.approval.file_change", "dispatched"),
            ):
                assert (
                    dict(
                        harness="codex",
                        namespace="app-server", binding=cap,
                        implementation="daemon",
                        outcome=outcome,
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

print("Codex isolated daemon ordinary approval observe and once-only decision passed.")
