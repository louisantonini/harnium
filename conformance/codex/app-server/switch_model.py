"""Scoped Codex loaded-thread model switch verification over an owned temporary isolated daemon with fake local Responses."""

MEMBERS = ['session.thread.model.set']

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
    """Local loopback Responses SSE server capturing requests and gating selected turns."""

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
    """Minimal RFC6455 client over AF_UNIX to seed threads and verify readback on the isolated daemon."""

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
        self.call(
            "initialize",
            {
                "clientInfo": {"name": "codex-switch-model-test", "version": "0.1.0"},
                "capabilities": {"experimentalApi": True},
            },
        )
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


active_turn_seen = threading.Event()
active_turn_gate = threading.Event()

plan = [
    # Turn 1 on thread 1 (initial model mock-model-a)
    {
        "events": fx_mod.text_response("turn1-ok", response_id="resp_sm_1", item_id="msg_sm_1"),
        "hold": None,
    },
    # Turn 2 on thread 1 (after switch to mock-model-b)
    {
        "events": fx_mod.text_response("turn2-ok", response_id="resp_sm_2", item_id="msg_sm_2"),
        "hold": None,
    },
    # Turn 3 on thread 1 (held active while switching to mock-model-c)
    {
        "events": fx_mod.text_response("turn3-held-ok", response_id="resp_sm_3", item_id="msg_sm_3"),
        "hold": active_turn_gate,
        "on_request": active_turn_seen,
    },
    # Turn 4 on thread 1 (subsequent turn after active switch -> must use mock-model-c)
    {
        "events": fx_mod.text_response("turn4-ok", response_id="resp_sm_4", item_id="msg_sm_4"),
        "hold": None,
    },
    # Turn 1 on thread 2 (seed persisted thread that will become notLoaded after daemon restart)
    {
        "events": fx_mod.text_response("thread2-seed-ok", response_id="resp_sm_5", item_id="msg_sm_5"),
        "hold": None,
    },
]

with GatedResponsesServer(plan) as server, tempfile.TemporaryDirectory(
    dir="/tmp", prefix="harnctl-cxsm-"
) as tmp:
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
model = "mock-model-a"
check_for_update_on_startup = false

[analytics]
enabled = false

[feedback]
enabled = false

[model_providers.local_mock]
name = "Local Mock"
base_url = "{server.base_url}"
requires_openai_auth = false

[projects."{proj}"]
trust_level = "trusted"
"""
    )

    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        TMPDIR=str(tmpdir),
        CODEX_HOME=str(codex_home),
    )

    # 1. Command help and capabilities report.
    help_res = run_cli(
        ["codex", "--trace", "app-server", "session", "model", "--help"],
        env=env,
        cwd=proj,
    )
    assert help_res.returncode == 0, help_res.stderr
    assert "Usage: app-server session model" in help_res.stdout
    assert "--socket <PATH>" in help_res.stdout
    assert "--thread <THREAD_ID>" in help_res.stdout
    assert "--model <MODEL>" in help_res.stdout
    assert "--expect <CURRENT_MODEL>" in help_res.stdout
    assert not help_res.stderr

    caps_res = run_cli(["codex", "capabilities"], env=env, cwd=proj)
    assert caps_res.returncode == 0, caps_res.stderr
    caps = json.loads(caps_res.stdout)["result"]
    cap = caps["reference"]["session.thread.model.set"]
    assert cap["implemented"] is True
    assert cap["available"] is None
    assert cap["requires_instance"] is True
    assert cap["command"] == "app-server session model"
    assert caps["commands"]["app-server session model"] == "session.thread.model.set"
    assert caps["reference"]["session.thread.settings.update"]["implemented"] is False

    # 2. Invalid arguments and missing socket must fail closed without auto-starting a daemon.
    missing_sock = sock_dir / "missing.sock"
    for bad_args in [
        ["--socket", str(missing_sock), "--thread", "01950000-0000-7000-8000-000000000001", "--model", "mock-model-b"],
        ["--socket", str(missing_sock), "--thread", "", "--model", "mock-model-b"],
        ["--socket", str(missing_sock), "--thread", "thr-1", "--model", ""],
        ["--socket", str(missing_sock), "--thread", "thr-1", "--model", "bad model"],
    ]:
        bad_res = run_cli(["codex", "app-server", "session", "model", *bad_args], env=env, cwd=proj)
        assert bad_res.returncode != 0 and not bad_res.stdout
    assert not missing_sock.exists() and not missing_sock.is_symlink()

    # 3. Start isolated Codex 0.179.0 App Server daemon.
    sock_path = sock_dir / "app-server.sock"
    daemon_proc = start_daemon(sock_path, env=env, cwd=proj)
    trace_file = trace_arg if trace_arg is not None else root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    ws = None
    try:
        ws = LocalDaemonWs(sock_path)
        started = ws.call(
            "thread/start",
            {
                "cwd": str(proj),
                "model": "mock-model-a",
                "approvalPolicy": "never",
                "sandbox": "read-only",
            },
        )
        tid = started["thread"]["id"]

        # Turn 1 with initial model mock-model-a.
        t1 = ws.call(
            "turn/start",
            {
                "threadId": tid,
                "input": [{"type": "text", "text": "turn one", "text_elements": []}],
            },
        )
        assert ws.wait_for_turn_event("turn/completed", tid, t1["turn"]["id"]) == "completed"
        assert server.requests[0].body["model"] == "mock-model-a"

        # Unknown thread ID must fail cleanly.
        unknown_res = run_cli(
            [
                "codex",
                "app-server",
                "session",
                "model",
                "--socket",
                str(sock_path),
                "--thread",
                "01950000-0000-7000-8000-000000000099",
                "--model",
                "mock-model-b",
            ],
            env=env,
            cwd=proj,
        )
        assert unknown_res.returncode != 0 and not unknown_res.stdout

        # --expect mismatch must fail closed BEFORE mutating state.
        expect_fail = run_cli(
            [
                "codex",
                "app-server",
                "session",
                "model",
                "--socket",
                str(sock_path),
                "--thread",
                tid,
                "--expect",
                "wrong-model",
                "--model",
                "mock-model-b",
            ],
            env=env,
            cwd=proj,
        )
        assert expect_fail.returncode != 0 and not expect_fail.stdout
        read_after_reject = ws.call("thread/read", {"threadId": tid, "includeTurns": False})
        assert read_after_reject["thread"]["model"] == "mock-model-a"

        # Switch idle loaded thread model: mock-model-a -> mock-model-b.
        ws._notifications.clear()
        switch_res = run_cli(
            [
                "codex",
                f"--trace={trace_file}",
                "app-server",
                "session",
                "model",
                "--socket",
                str(sock_path),
                "--thread",
                tid,
                "--expect",
                "mock-model-a",
                "--model",
                "mock-model-b",
            ],
            env=env,
            cwd=proj,
        )
        assert switch_res.returncode == 0, switch_res.stderr
        assert not switch_res.stderr
        payload = json.loads(switch_res.stdout)
        assert payload["meta"] == {
            "harness": "codex",
            "capability": "session.thread.model.set",
            "implementation": "daemon",
            "outcome": "confirmed",
        }
        result = payload["result"]
        assert result["thread_id"] == tid
        assert result["model"] == "mock-model-b"
        assert result["previous_model"] == "mock-model-a"
        assert result["changed"] is True
        assert result["thread_status"] == "idle"
        assert result["scope"] == "subsequent_turns"
        assert result["daemon"]["socket"] == str(sock_path)
        assert result["daemon"]["codex_home"] == str(codex_home.resolve())

        # Independent readback + notification check on the daemon connection.
        read_after_switch = ws.call("thread/read", {"threadId": tid, "includeTurns": False})
        assert read_after_switch["thread"]["model"] == "mock-model-b"
        settings_notif = ws.wait_for(
            lambda n: (
                n.get("method") == "thread/settings/updated"
                and (n.get("params") or {}).get("threadId") == tid
            ),
            desc="thread/settings/updated mock-model-b",
        )
        assert settings_notif["params"]["threadSettings"]["model"] == "mock-model-b"

        # Turn 2 without per-turn model override must use mock-model-b.
        t2 = ws.call(
            "turn/start",
            {
                "threadId": tid,
                "input": [{"type": "text", "text": "turn two", "text_elements": []}],
            },
        )
        assert ws.wait_for_turn_event("turn/completed", tid, t2["turn"]["id"]) == "completed"
        assert server.requests[1].body["model"] == "mock-model-b"

        # Idempotent switch to the same model reports changed=false and keeps model.
        noop_res = run_cli(
            [
                "codex",
                "app-server",
                "session",
                "model",
                "--socket",
                str(sock_path),
                "--thread",
                tid,
                "--expect",
                "mock-model-b",
                "--model",
                "mock-model-b",
            ],
            env=env,
            cwd=proj,
        )
        assert noop_res.returncode == 0, noop_res.stderr
        noop_payload = json.loads(noop_res.stdout)
        assert noop_payload["meta"]["outcome"] == "confirmed"
        assert noop_payload["result"]["changed"] is False
        assert noop_payload["result"]["previous_model"] == "mock-model-b"
        assert noop_payload["result"]["model"] == "mock-model-b"

        # Switch while a turn is active: running turn keeps mock-model-b, subsequent turn uses mock-model-c.
        t3 = ws.call(
            "turn/start",
            {
                "threadId": tid,
                "input": [{"type": "text", "text": "turn three held", "text_elements": []}],
            },
        )
        assert active_turn_seen.wait(timeout=10.0), "turn 3 did not reach fake Responses server"
        assert server.requests[2].body["model"] == "mock-model-b"

        active_read = ws.call("thread/read", {"threadId": tid, "includeTurns": False})
        assert active_read["thread"]["status"]["type"] == "active"

        active_switch_res = run_cli(
            [
                "codex",
                "app-server",
                "session",
                "model",
                "--socket",
                str(sock_path),
                "--thread",
                tid,
                "--model",
                "mock-model-c",
            ],
            env=env,
            cwd=proj,
        )
        assert active_switch_res.returncode == 0, active_switch_res.stderr
        active_payload = json.loads(active_switch_res.stdout)
        assert active_payload["meta"]["outcome"] == "confirmed"
        assert active_payload["result"]["thread_status"] == "active"
        assert active_payload["result"]["previous_model"] == "mock-model-b"
        assert active_payload["result"]["model"] == "mock-model-c"
        assert active_payload["result"]["changed"] is True

        active_turn_gate.set()
        assert ws.wait_for_turn_event("turn/completed", tid, t3["turn"]["id"]) == "completed"

        t4 = ws.call(
            "turn/start",
            {
                "threadId": tid,
                "input": [{"type": "text", "text": "turn four", "text_elements": []}],
            },
        )
        assert ws.wait_for_turn_event("turn/completed", tid, t4["turn"]["id"]) == "completed"
        assert server.requests[3].body["model"] == "mock-model-c"

        # Seed a second persisted thread, then restart daemon so it is persisted-but-notLoaded.
        started2 = ws.call(
            "thread/start",
            {
                "cwd": str(proj),
                "model": "mock-model-a",
                "approvalPolicy": "never",
                "sandbox": "read-only",
            },
        )
        tid2 = started2["thread"]["id"]
        t2_seed = ws.call(
            "turn/start",
            {
                "threadId": tid2,
                "input": [{"type": "text", "text": "persist thread 2", "text_elements": []}],
            },
        )
        assert ws.wait_for_turn_event("turn/completed", tid2, t2_seed["turn"]["id"]) == "completed"

        ws.close()
        ws = None
        stop_daemon(daemon_proc)
        if sock_path.exists():
            sock_path.unlink()

        # Restart daemon; tid2 is now persisted on disk (`notLoaded`) and must NOT be cold-resumed.
        daemon_proc = start_daemon(sock_path, env=env, cwd=proj)
        ws = LocalDaemonWs(sock_path)
        pre_not_loaded = ws.call("thread/read", {"threadId": tid2, "includeTurns": False})
        assert pre_not_loaded["thread"]["status"]["type"] == "notLoaded"

        not_loaded_res = run_cli(
            [
                "codex",
                "app-server",
                "session",
                "model",
                "--socket",
                str(sock_path),
                "--thread",
                tid2,
                "--model",
                "mock-model-d",
            ],
            env=env,
            cwd=proj,
        )
        assert not_loaded_res.returncode != 0 and not not_loaded_res.stdout
        assert "not loaded" in not_loaded_res.stderr

        post_not_loaded = ws.call("thread/read", {"threadId": tid2, "includeTurns": False})
        assert post_not_loaded["thread"]["status"]["type"] == "notLoaded"
        assert post_not_loaded["thread"]["model"] == "mock-model-a"

        # Verify trace file recorded the confirmed switch receipt.
        records = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
        assert any(
            r.get("harness") == "codex"
            and r.get("capability") == "session.thread.model.set"
            and r.get("implementation") == "daemon"
            and r.get("outcome") == "confirmed"
            for r in records
        )
        assert not server.unexpected, f"unexpected HTTP requests: {server.unexpected}"
    finally:
        active_turn_gate.set()
        if ws is not None:
            ws.close()
        stop_daemon(daemon_proc)
