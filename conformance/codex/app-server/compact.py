"""Scoped Codex live context compaction dispatch verification over an owned temporary isolated daemon with fake local Responses."""

MEMBERS = ['session.thread.compact.start']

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
    """Local loopback Responses SSE server that can hold specific turns/compactions open on threading.Events."""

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
                    on_request = None
                else:
                    events = step["events"]
                    hold = step.get("hold")
                    on_request = step.get("on_request")

                if on_request is not None:
                    on_request.set()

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
    """Minimal RFC6455 client over AF_UNIX to drive mock threads and observe compaction lifecycle events."""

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
        self.call("initialize", {"clientInfo": {"name": "codex-compact-test", "version": "0.1.0"}})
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

    def wait_for(self, predicate, *, desc: str, timeout: float = 10.0) -> dict:
        deadline = time.monotonic() + timeout
        while True:
            for idx, notif in enumerate(self._notifications):
                if predicate(notif):
                    return self._notifications.pop(idx)
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError(f"timed out waiting for {desc}; buffered={self._notifications[-8:]}")
            self._sock.settimeout(min(remaining, 1.0))
            try:
                msg = self._recv()
            except socket.timeout:
                continue
            if "method" in msg and "id" not in msg:
                self._notifications.append(msg)

    def wait_for_turn_event(self, method: str, thread_id: str, turn_id: str, timeout: float = 10.0) -> str:
        notif = self.wait_for(
            lambda n: (
                n.get("method") == method
                and (n.get("params") or {}).get("threadId") == thread_id
                and ((n.get("params") or {}).get("turn") or {}).get("id") == turn_id
            ),
            desc=f"{method} on {thread_id}/{turn_id}",
            timeout=timeout,
        )
        return ((notif.get("params") or {}).get("turn") or {}).get("status")

    def wait_for_compaction_item(self, method: str, thread_id: str, timeout: float = 10.0) -> dict:
        notif = self.wait_for(
            lambda n: (
                n.get("method") == method
                and (n.get("params") or {}).get("threadId") == thread_id
                and ((n.get("params") or {}).get("item") or {}).get("type") == "contextCompaction"
            ),
            desc=f"{method} contextCompaction on {thread_id}",
            timeout=timeout,
        )
        return notif["params"]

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


active_turn_gate = threading.Event()
compact_request_seen = threading.Event()
compact_gate = threading.Event()

plan = [
    {
        "events": fx_mod.text_response("seed-reply-ok", response_id="resp_cp_seed", item_id="msg_cp_seed"),
        "hold": None,
    },
    {
        "events": fx_mod.text_response("held-turn-ok", response_id="resp_cp_held", item_id="msg_cp_held"),
        "hold": active_turn_gate,
    },
    {
        "events": fx_mod.text_response(
            "MANUAL_COMPACT_SUMMARY_0179",
            response_id="resp_cp_compact",
            item_id="msg_cp_compact",
        ),
        "hold": compact_gate,
        "on_request": compact_request_seen,
    },
]

# 1. Verify against an owned temporary isolated Codex local daemon + fake local Responses server.
with GatedResponsesServer(plan) as server, tempfile.TemporaryDirectory(prefix="harnctl-cxcp-") as tmp:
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

    # Help output exposes explicit --socket and --thread options and emits no trace.
    help_res = run_cli(["codex", "--trace", "app-server", "session", "compact", "--help"], env=env, cwd=proj)
    assert help_res.returncode == 0, help_res.stderr
    assert "Usage: app-server session compact" in help_res.stdout
    for flag in ("--socket <PATH>", "--thread <THREAD_ID>"):
        assert flag in help_res.stdout, (flag, help_res.stdout)
    assert not help_res.stderr

    # Capabilities report advertises session.thread.compact.start as instance-scoped submit.
    caps_res = run_cli(["codex", "bindings"], env=env, cwd=proj)
    assert caps_res.returncode == 0, caps_res.stderr
    caps = json.loads(caps_res.stdout)["result"]
    entry = caps["interfaces"]["app-server"]["session.thread.compact.start"]
    assert entry["implemented"] is True, entry
    assert entry["available"] is None, entry
    assert entry["requires_instance"] is True, entry
    assert entry["command"] == "app-server session compact", entry
    assert entry["contract"]["effect"] == "submit", entry
    assert caps["commands"]["app-server session compact"] == "session.thread.compact.start"

    # Missing socket fails cleanly and NEVER auto-starts a daemon.
    missing_sock = sock_dir / "missing.sock"
    missing_res = run_cli(
        ["codex", "app-server", "session", "compact", "--socket", str(missing_sock), "--thread", "t1"],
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
            initial = driver.call("thread/start", {
                "cwd": str(proj), "model": "gpt-5.3-codex", "approvalPolicy": "on-request",
                "sandbox": "read-only", "config": {"model_reasoning_effort": "low"},
            })
            assert initial["model"] == "gpt-5.3-codex" and initial["reasoningEffort"] == "low"
            assert initial["approvalPolicy"] == "on-request" and initial["sandbox"]["type"] == "readOnly"
            thread_id = initial["thread"]["id"]
            assert thread_id

            # Unknown thread ID is rejected before thread/compact/start.
            unknown_res = run_cli(
                [
                    "codex",
                    "app-server",
                    "session",
                    "compact",
                    "--socket",
                    str(sock_path),
                    "--thread",
                    "01950000-0000-7000-8000-000000000099",
                ],
                env=env,
                cwd=proj,
            )
            assert unknown_res.returncode != 0 and not unknown_res.stdout

            # Seed one completed turn so the mock thread has real conversation history to compact.
            seed_turn = driver.call(
                "turn/start",
                {
                    "threadId": thread_id,
                    "input": [{"type": "text", "text": "seed compaction history", "text_elements": []}],
                },
            )["turn"]["id"]
            assert driver.wait_for_turn_event("turn/completed", thread_id, seed_turn) == "completed"

            # Start a held turn to verify the active-thread guard rejects compaction while busy.
            held_turn = driver.call(
                "turn/start",
                {
                    "threadId": thread_id,
                    "input": [{"type": "text", "text": "hold turn active", "text_elements": []}],
                },
            )["turn"]["id"]
            assert driver.wait_for_turn_event("turn/started", thread_id, held_turn) == "inProgress"

            busy_res = run_cli(
                [
                    "codex",
                    "app-server",
                    "session",
                    "compact",
                    "--socket",
                    str(sock_path),
                    "--thread",
                    thread_id,
                ],
                env=env,
                cwd=proj,
            )
            assert busy_res.returncode != 0 and not busy_res.stdout
            assert "already has an active turn" in busy_res.stderr, busy_res.stderr
            assert not compact_request_seen.is_set()

            # Release held turn and wait until thread returns to idle.
            active_turn_gate.set()
            assert driver.wait_for_turn_event("turn/completed", thread_id, held_turn) == "completed"
            assert len(server.requests) == 2, len(server.requests)

            # Dispatch compaction on the now-idle loaded thread while compact_gate holds completion.
            compact_res = run_cli(
                [
                    "codex",
                    f"--trace={trace_file}",
                    "app-server",
                    "session",
                    "compact",
                    "--socket",
                    str(sock_path),
                    "--thread",
                    thread_id,
                ],
                env=env,
                cwd=proj,
            )
            assert compact_res.returncode == 0, (compact_res.stderr, compact_res.stdout)
            assert not compact_res.stderr
            payload = json.loads(compact_res.stdout)
            assert payload["meta"] == dict(
                harness="codex",
                namespace="app-server", binding="session.thread.compact.start",
                implementation="daemon",
                outcome="dispatched",
            )
            assert payload["result"]["thread_id"] == thread_id
            assert payload["result"]["status"] == "dispatched"
            assert payload["result"]["completed"] is False
            assert payload["result"]["daemon"]["version"] == REVISION
            assert Path(payload["result"]["daemon"]["codex_home"]).resolve() == codex_home

            # Confirm dispatch returned BEFORE async compaction finished.
            assert not compact_gate.is_set()
            started = driver.wait_for_compaction_item("item/started", thread_id)
            assert compact_request_seen.wait(timeout=10.0), "compaction request did not reach mock Responses server"

            # Re-invoking compact while compaction turn is in-flight is also rejected by the idle guard.
            during_compact = run_cli(
                [
                    "codex",
                    "app-server",
                    "session",
                    "compact",
                    "--socket",
                    str(sock_path),
                    "--thread",
                    thread_id,
                ],
                env=env,
                cwd=proj,
            )
            assert during_compact.returncode != 0 and not during_compact.stdout
            assert "already has an active turn" in during_compact.stderr, during_compact.stderr

            # Release the mock Responses compaction stream and observe async completion.
            compact_gate.set()
            completed = driver.wait_for_compaction_item("item/completed", thread_id)
            assert started["item"]["id"] == completed["item"]["id"]
            assert driver.wait_for_turn_event("turn/completed", thread_id, started["turnId"]) == "completed"
            assert len(server.requests) == 3, len(server.requests)
        finally:
            active_turn_gate.set()
            compact_gate.set()
            driver.close()
    finally:
        stop_daemon(daemon_proc)

    # After daemon shutdown, targeting the same socket must fail and NOT auto-start.
    stopped = run_cli(
        ["codex", "app-server", "session", "compact", "--socket", str(sock_path), "--thread", thread_id],
        env=env,
        cwd=proj,
    )
    assert stopped.returncode != 0 and not stopped.stdout
    assert not sock_path.exists() and not sock_path.is_symlink()

    # Restart a fresh daemon on the same codex_home: persisted thread is now notLoaded.
    # session compact MUST reject notLoaded and MUST NOT implicitly resume it.
    sock_path2 = sock_dir / "daemon2.sock"
    daemon_proc2 = start_daemon(sock_path2, env=env, cwd=proj)
    try:
        not_loaded = run_cli(
            [
                "codex",
                "app-server",
                "session",
                "compact",
                "--socket",
                str(sock_path2),
                "--thread",
                thread_id,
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
        assert len(server.requests) == 3, len(server.requests)

        # Verify the summary reaches the next model request across a daemon restart.
        resumed = LocalDaemonWs(sock_path2)
        try:
            state = resumed.call("thread/resume", {"threadId": thread_id})
            assert state["thread"]["id"] == thread_id
            for key in ("model", "reasoningEffort", "approvalPolicy", "sandbox", "cwd"):
                assert state[key] == initial[key], (key, initial[key], state[key])
            followup = resumed.call("turn/start", {
                "threadId": thread_id,
                "input": [{"type": "text", "text": "after-compact-cedar", "text_elements": []}],
            })["turn"]["id"]
            assert resumed.wait_for_turn_event("turn/completed", thread_id, followup) == "completed"
            continuation = json.dumps(server.requests[-1].body["input"])
            assert "after-compact-cedar" in continuation
            assert "MANUAL_COMPACT_SUMMARY_0179" in continuation, continuation[-500:]
        finally:
            resumed.close()
    finally:
        stop_daemon(daemon_proc2)

    trace_lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
    assert (
        dict(
            harness="codex",
            namespace="app-server", binding="session.thread.compact.start",
            implementation="daemon",
            outcome="dispatched",
        )
        in trace_lines
    ), trace_lines
    assert not server.unexpected, server.unexpected
    assert not (codex_home / "auth.json").exists()

# 2. Version gating rejects mismatched Codex CLI revision before connecting.
with tempfile.TemporaryDirectory(prefix="harnctl-cxcp-ver-") as tmp:
    work = Path(tmp).resolve()
    fake = work / "codex"
    fake.write_text("#!/bin/sh\necho 'codex-cli 0.178.0'\n", encoding="utf-8")
    fake.chmod(0o700)
    env = dict(PATH=str(work), HOME=str(work), CODEX_HOME=str(work))
    gated = run_cli(
        ["codex", "app-server", "session", "compact", "--socket", str(work / "missing.sock"), "--thread", "t1"],
        env=env,
        cwd=work,
    )
    assert gated.returncode != 0 and not gated.stdout
    assert "unsupported Codex revision" in gated.stderr, gated.stderr

print("Codex isolated daemon guarded context compaction dispatch passed.")
