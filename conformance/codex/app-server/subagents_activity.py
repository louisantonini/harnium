"""Scoped Codex bounded subagent activity observation verification over an owned temporary isolated daemon."""

MEMBERS = ['subagents.protocol.observe-activity', 'protocol.turn.start', 'session.thread.read']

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


def collaboration_response(name, arguments, call_id, response_id):
    return [
        fx_mod.ev_response_created(response_id),
        {
            "type": "response.output_item.done",
            "item": {
                "type": "function_call",
                "call_id": call_id,
                "namespace": "collaboration",
                "name": name,
                "arguments": json.dumps(arguments),
            },
        },
        fx_mod.ev_completed(response_id),
    ]


class GatedResponsesServer:
    """Local loopback Responses SSE server that routes parent and subagent requests."""

    def __init__(self, turn_gate):
        self._turn_gate = turn_gate
        self._lock = threading.Lock()
        self.requests = []
        self.unexpected = []
        self._parent_step = 0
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
                body_str = json.dumps(body or {})

                hold = None
                if "v2 interrupt ping" in body_str and "spawn interruptible" not in body_str:
                    hold = v2_int_gate
                    events = fx_mod.text_response(
                        "v2-int-finished",
                        response_id="resp_v2_int",
                        item_id="msg_v2_int",
                    )
                elif "v1 worker ping" in body_str and "v1 spawn" not in body_str:
                    if "v1-steer-token" in body_str:
                        events = fx_mod.text_response("v1-steered-reply", response_id="resp_v1_steer", item_id="msg_v1_steer")
                    elif "v1-direct-prompt" in body_str:
                        events = fx_mod.text_response("v1-direct-reply", response_id="resp_v1_direct", item_id="msg_v1_direct")
                    elif "v1-cold-resume-prompt" in body_str:
                        events = fx_mod.text_response("v1-cold-reply", response_id="resp_v1_cold", item_id="msg_v1_cold")
                    else:
                        hold = v1_worker_gate
                        events = fx_mod.text_response("v1-worker-finished", response_id="resp_v1_worker", item_id="msg_v1_worker")
                elif "v1 interrupt ping" in body_str and "v1 int spawn" not in body_str:
                    hold = v1_int_gate
                    events = fx_mod.text_response("v1-int-finished", response_id="resp_v1_int", item_id="msg_v1_int")
                elif "v1 spawn" in body_str:
                    outputs = captured.function_call_outputs()
                    if "v1_spawn" not in outputs:
                        events = [
                            fx_mod.ev_response_created("resp_v1_p1"),
                            {
                                "type": "response.output_item.done",
                                "item": {
                                    "type": "function_call",
                                    "call_id": "v1_spawn",
                                    "namespace": "multi_agent_v1",
                                    "name": "spawn_agent",
                                    "arguments": json.dumps({"message": "v1 worker ping", "agent_type": "worker"}),
                                },
                            },
                            fx_mod.ev_completed("resp_v1_p1"),
                        ]
                    else:
                        events = fx_mod.text_response("v1-parent-done", response_id="resp_v1_p2", item_id="msg_v1_p2")
                elif "v1 int spawn" in body_str:
                    outputs = captured.function_call_outputs()
                    if "v1_int_spawn" not in outputs:
                        events = [
                            fx_mod.ev_response_created("resp_v1_ip1"),
                            {
                                "type": "response.output_item.done",
                                "item": {
                                    "type": "function_call",
                                    "call_id": "v1_int_spawn",
                                    "namespace": "multi_agent_v1",
                                    "name": "spawn_agent",
                                    "arguments": json.dumps({"message": "v1 interrupt ping", "agent_type": "worker"}),
                                },
                            },
                            fx_mod.ev_completed("resp_v1_ip1"),
                        ]
                    else:
                        events = fx_mod.text_response("v1-int-parent-done", response_id="resp_v1_ip2", item_id="msg_v1_ip2")
                elif "spawn interruptible" in body_str and "call_int_spawn" not in captured.function_call_outputs():
                    events = collaboration_response(
                        "spawn_agent",
                        {"task_name": "worker_int", "message": "v2 interrupt ping", "fork_turns": "none"},
                        "call_int_spawn", "resp_v2_ip1",
                    )
                elif "worker ping" in body_str and "spawn a worker" not in body_str:
                    again = "worker followup" in body_str
                    if not again:
                        hold = worker_gate
                    events = fx_mod.text_response(
                        "second reply" if again else "worker-finished",
                        response_id="resp_second" if again else "resp_worker",
                        item_id="msg_second" if again else "msg_worker",
                    )
                else:
                    with server._lock:
                        server._parent_step += 1
                        step = server._parent_step
                    if step == 1:
                        events = collaboration_response(
                            "spawn_agent",
                            {"task_name": "worker_a", "message": "worker ping", "fork_turns": "none"},
                            "call_spawn_1", "resp_parent_1",
                        )
                        hold = server._turn_gate
                    elif "continue the worker" in body_str and "call_continue" not in captured.function_call_outputs():
                        events = collaboration_response(
                            "followup_task",
                            {"target": "/root/worker_a", "message": "worker followup"},
                            "call_continue", "resp_continue",
                        )
                    else:
                        events = fx_mod.text_response(
                            "parent-finished",
                            response_id=f"resp_parent_{step}",
                            item_id=f"msg_parent_{step}",
                        )

                with server._lock:
                    server.requests.append(captured)

                if hold is not None:
                    first_chunk = fx_mod.encode_sse(events[:1])
                    rest_chunk = fx_mod.encode_sse(events[1:])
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
        buf = b""
        while b"\r\n\r\n" not in buf:
            chunk = self._sock.recv(4096)
            if not chunk:
                raise RuntimeError("EOF during WS upgrade")
            buf += chunk
        header, rest = buf.split(b"\r\n\r\n", 1)
        if b"101" not in header.splitlines()[0]:
            raise RuntimeError(f"WS upgrade failed: {header!r}")
        self._buf = bytearray(rest)
        self._req_id = 0
        self._notifications = []
        self.call(
            "initialize",
            {
                "clientInfo": {"name": "harnctl-subagents-activity-test", "version": "0.1.0"},
                "capabilities": {"experimentalApi": False},
            },
        )
        self._send({"method": "initialized"})

    def _read_exact(self, n: int) -> bytes:
        while len(self._buf) < n:
            chunk = self._sock.recv(4096)
            if not chunk:
                raise EOFError("WS closed")
            self._buf.extend(chunk)
        out = bytes(self._buf[:n])
        del self._buf[:n]
        return out

    def _send_frame(self, opcode: int, payload: bytes):
        mask = os.urandom(4)
        header = bytearray([0x80 | opcode])
        length = len(payload)
        if length < 126:
            header.append(0x80 | length)
        elif length < 65536:
            header.append(0x80 | 126)
            header.extend(struct.pack("!H", length))
        else:
            header.append(0x80 | 127)
            header.extend(struct.pack("!Q", length))
        header.extend(mask)
        masked = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
        self._sock.sendall(bytes(header) + masked)

    def _send(self, obj: dict):
        self._send_frame(0x1, json.dumps(obj).encode("utf-8"))

    def _recv(self) -> dict:
        while True:
            b1, b2 = self._read_exact(2)
            opcode = b1 & 0x0F
            masked = (b2 & 0x80) != 0
            length = b2 & 0x7F
            if length == 126:
                length = struct.unpack("!H", self._read_exact(2))[0]
            elif length == 127:
                length = struct.unpack("!Q", self._read_exact(8))[0]
            mask = self._read_exact(4) if masked else b""
            payload = self._read_exact(length)
            if masked:
                payload = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
            if opcode == 0x9:
                self._send_frame(0xA, payload)
                continue
            if opcode == 0xA:
                continue
            if opcode == 0x8:
                raise EOFError("WS close frame")
            if opcode == 0x1:
                return json.loads(payload.decode("utf-8"))

    def call(self, method: str, params=None):
        self._req_id += 1
        req_id = self._req_id
        frame = {"id": req_id, "method": method}
        if params is not None:
            frame["params"] = params
        self._send(frame)
        while True:
            msg = self._recv()
            if msg.get("id") == req_id:
                if "error" in msg:
                    raise RuntimeError(f"{method} failed: {msg['error']}")
                return msg["result"]
            if "method" in msg and "id" not in msg:
                self._notifications.append(msg)

    def wait_for_turn_event(self, method: str, thread_id: str, turn_id: str, timeout: float = 10.0):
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


worker_gate = threading.Event()
turn_gate = threading.Event()
v2_int_gate = threading.Event()
v1_worker_gate = threading.Event()
v1_int_gate = threading.Event()

with GatedResponsesServer(turn_gate) as server, tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-cxsact-") as tmp:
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
multi_agent_v2 = true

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
        no_proxy="http://127.0.0.1,localhost",
    )

    # 1. Help output exposes explicit flags.
    help_res = run_cli(["codex", "app-server", "subagents", "activity", "--help"], env=env, cwd=proj)
    assert help_res.returncode == 0, help_res.stderr
    assert "Usage: app-server subagents activity" in help_res.stdout
    for opt in (
        "--socket <PATH>",
        "--thread <THREAD_ID>",
        "--turn <TURN_ID>",
        "--agent <AGENT_THREAD_ID>",
        "--kind <KIND>",
        "--limit <COUNT>",
        "--timeout-ms <MS>",
        "--until-turn-end",
    ):
        assert opt in help_res.stdout, f"missing {opt} in {help_res.stdout}"
    assert not help_res.stderr

    # 2. Capabilities report advertises subagents.protocol.observe-activity.
    caps_res = run_cli(["codex", "bindings"], env=env, cwd=proj)
    assert caps_res.returncode == 0, caps_res.stderr
    caps = json.loads(caps_res.stdout)["result"]
    entry = caps["interfaces"]["app-server"]["subagents.protocol.observe-activity"]
    assert entry["implemented"] is True, entry
    assert entry["available"] is None, entry
    assert entry["requires_instance"] is True, entry
    assert entry["command"] == "app-server subagents activity", entry
    assert entry["contract"]["effect"] == "observe", entry
    assert caps["commands"]["app-server subagents activity"] == "subagents.protocol.observe-activity"

    # 3. Missing socket fails cleanly without auto-starting a daemon.
    missing_sock = sock_dir / "missing.sock"
    missing_res = run_cli(
        ["codex", "app-server", "subagents", "activity", "--socket", str(missing_sock), "--thread", "t1"],
        env=env,
        cwd=proj,
    )
    assert missing_res.returncode != 0 and not missing_res.stdout
    assert not missing_sock.exists() and not missing_sock.is_symlink()

    # 4. Start owned temporary isolated Codex daemon.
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

            # Start a gated turn on the loaded parent thread that will spawn a V2 subagent.
            started_turn = driver.call(
                "turn/start",
                {
                    "threadId": thread_id,
                    "input": [{"type": "text", "text": "spawn a worker"}],
                },
            )
            turn_id = started_turn["turn"]["id"]
            driver.wait_for_turn_event("turn/started", thread_id, turn_id, timeout=10.0)

            # Launch bounded subagent activity observation while parent turn is active.
            obs_proc = subprocess.Popen(
                [
                    binary,
                    "codex",
                    f"--trace={trace_file}",
                    "app-server",
                    "subagents",
                    "activity",
                    "--socket",
                    str(sock_path),
                    "--thread",
                    thread_id,
                    "--turn",
                    turn_id,
                    "--timeout-ms",
                    "15000",
                    "--until-turn-end",
                ],
                cwd=proj,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )

            # Give the observer time to connect, thread/read, and thread/resume before releasing.
            time.sleep(0.8)
            turn_gate.set()

            obs_out, obs_err = obs_proc.communicate(timeout=20)
            assert obs_proc.returncode == 0, f"stderr: {obs_err}"
            payload = json.loads(obs_out)
            assert payload["meta"]["harness"] == "codex", payload
            assert payload["meta"]["binding"] == "subagents.protocol.observe-activity", payload
            assert payload["meta"]["implementation"] == "daemon", payload
            assert payload["meta"]["outcome"] == "observed", payload

            res = payload["result"]
            assert res["thread_id"] == thread_id, res
            assert res["turn_filter"] == turn_id, res
            assert res["until_turn_end"] is True, res
            assert res["stop_reason"] == "turn_completed", res
            assert res["truncated"] is False, res
            assert res["subscription"]["method"] == "thread/resume", res
            assert res["subscription"]["exclude_turns"] is True, res
            assert res["subscription"]["unsubscribed"] is True, res
            assert res["dropped_non_activity_count"] >= 1, res

            activities = res["activities"]
            tool_outs = [r.function_call_outputs() for r in server.requests]
            assert len(activities) >= 1, f"expected subAgentActivity items, got {res}; tool_outs={tool_outs}"
            started_items = [a for a in activities if a["kind"] == "started"]
            assert len(started_items) >= 1, f"expected started subAgentActivity, got {activities}"
            for act in activities:
                assert act["thread_id"] == thread_id, act
                assert act["turn_id"] == turn_id, act
                assert act["method"] in ("item/started", "item/completed"), act
                assert act["phase"] in ("started", "completed"), act
                assert act["agent_thread_id"] and isinstance(act["agent_thread_id"], str), act
                assert "worker_a" in act["agent_path"], act
                assert act["params"]["item"]["type"] == "subAgentActivity", act
                assert isinstance(act["emitted_at_ms"], int) and act["emitted_at_ms"] > 0, act
                assert act["notification"] == {
                    "method": act["method"],
                    "params": act["params"],
                    "emittedAtMs": act["emitted_at_ms"],
                }, act

            # 5. Bounded timeout on idle loaded thread returns cleanly with unsubscribed=True.
            driver.wait_for_turn_event("turn/completed", thread_id, turn_id, timeout=10.0)
            idle_res = run_cli(
                [
                    "codex",
                    "app-server",
                    "subagents",
                    "activity",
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

            child = started_items[0]["agent_thread_id"]

            def status(tid):
                run = run_cli(
                    ["codex", f"--trace={trace_file}", "app-server", "turn", "status",
                     "--socket", str(sock_path), "--thread", tid],
                    env=env, cwd=proj,
                )
                assert run.returncode == 0, run.stderr
                return json.loads(run.stdout)["result"]

            def completed(tid, previous=None):
                deadline = time.monotonic() + 10
                while time.monotonic() < deadline:
                    current = status(tid)
                    latest = current["latest_turn"]
                    if (current["thread_status"] == "idle" and latest and
                            latest["status"] == "completed" and latest["id"] != previous):
                        return latest["id"]
                    time.sleep(0.1)
                raise AssertionError(current)

            # The parent can finish while a worker is still running.
            assert completed(thread_id) == turn_id
            running = status(child)
            assert running["parent_thread_id"] == thread_id, running
            assert running["thread_status"] == "active", running
            assert running["can_accept_direct_input"] is False, running
            child_turn = running["active_turn"]["id"]
            driver.close()
            driver = LocalDaemonWs(sock_path)
            assert status(child)["active_turn"]["id"] == child_turn

            # V2 rejects live turn steer on a running child.
            denied_steer = run_cli(
                ["codex", "app-server", "turn", "steer", "--socket", str(sock_path),
                 "--thread", child, "--turn", child_turn, "forbidden-steer"],
                env=env, cwd=proj,
            )
            assert denied_steer.returncode != 0 and not denied_steer.stdout
            assert "direct app-server input is not allowed" in denied_steer.stderr, denied_steer.stderr

            worker_gate.set()
            assert completed(child) == child_turn

            # V2 rejects direct input (turn start, session model, session compact, non-mailbox inject-items).
            assert status(child)["can_accept_direct_input"] is False
            for rejected_cmd in (
                ["codex", "app-server", "turn", "start", "--socket", str(sock_path),
                 "--thread", child, "forbidden-direct-prompt"],
                ["codex", "app-server", "session", "model", "--socket", str(sock_path),
                 "--thread", child, "--model", fx_mod.DEFAULT_MODEL],
                ["codex", "app-server", "session", "compact", "--socket", str(sock_path),
                 "--thread", child],
                ["codex", "app-server", "thread", "inject-items", "--socket", str(sock_path),
                 "--thread", child, "--items", json.dumps([{"type": "message", "role": "user", "content": [{"type": "input_text", "text": "forbidden-inject"}]}])],
            ):
                denied = run_cli(rejected_cmd, env=env, cwd=proj)
                assert denied.returncode != 0 and not denied.stdout, (rejected_cmd, denied.stdout, denied.stderr)
                assert "direct app-server input is not allowed" in denied.stderr, (rejected_cmd, denied.stderr)

            # V2 allows external turn interrupt on a running child.
            int_parent = driver.call("thread/start", {"cwd": str(proj), "ephemeral": False})["thread"]["id"]
            driver.call("turn/start", {"threadId": int_parent, "input": [{"type": "text", "text": "spawn interruptible"}]})
            deadline_v2 = time.monotonic() + 10.0
            v2_int_child = None
            while time.monotonic() < deadline_v2:
                listed = run_cli(["codex", "app-server", "subagents", "list", "--project", str(proj), int_parent], env=env, cwd=proj)
                if listed.returncode == 0 and json.loads(listed.stdout)["result"]["data"]:
                    cand = json.loads(listed.stdout)["result"]["data"][0]["id"]
                    st = status(cand)
                    if st.get("active_turn"):
                        v2_int_child = cand
                        v2_int_turn = st["active_turn"]["id"]
                        break
                time.sleep(0.05)
            assert v2_int_child is not None, "V2 interruptible child did not become active"
            v2_int_res = run_cli(
                ["codex", "app-server", "turn", "interrupt", "--socket", str(sock_path),
                 "--thread", v2_int_child, "--turn", v2_int_turn],
                env=env, cwd=proj,
            )
            assert v2_int_res.returncode == 0, v2_int_res.stderr
            assert json.loads(v2_int_res.stdout)["result"]["terminal_status"] == "interrupted"
            v2_int_gate.set()
            followup = run_cli(
                ["codex", f"--trace={trace_file}", "app-server", "turn", "start",
                 "--socket", str(sock_path), "--thread", thread_id, "continue the worker"],
                env=env, cwd=proj,
            )
            assert followup.returncode == 0, followup.stderr
            assert completed(thread_id, turn_id) == json.loads(followup.stdout)["result"]["turn_id"]
            next_child_turn = completed(child, child_turn)
            assert status(child)["parent_thread_id"] == thread_id
            inputs = [json.dumps(r.body["input"]) for r in server.requests]
            assert not any("forbidden-direct-prompt" in body for body in inputs)
            assert any("worker followup" in body and "worker-finished" in body
                       and "worker ping" in body and "spawn a worker" not in body for body in inputs)

            # 6. Unknown/unloaded thread must fail closed and never mutate loaded threads.
            before_loaded = driver.call("thread/loaded/list", {})["data"]
            unknown_res = run_cli(
                [
                    "codex",
                    "app-server",
                    "subagents",
                    "activity",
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
            v2_int_gate.set()
            worker_gate.set()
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

    # After daemon shutdown, a fresh stdio reader can recover both child turns.
    persisted = run_cli(
        ["codex", f"--trace={trace_file}", "app-server", "session", "read",
         "--project", str(proj), child, "--include-turns"],
        env=env, cwd=proj,
    )
    assert persisted.returncode == 0, persisted.stderr
    saved = json.loads(persisted.stdout)["result"]["thread"]
    assert saved["id"] == child and saved["parentThreadId"] == thread_id
    assert [(t["id"], t["status"]) for t in saved["turns"]] == [
        (child_turn, "completed"), (next_child_turn, "completed"),
    ]
    assert "worker-finished" in json.dumps(saved["turns"][0])
    assert "second reply" in json.dumps(saved["turns"][1])

    # V2 parent-dependent resume on a fresh daemon: unloaded V2 child requires parent resume first.
    sock_v2_cold = sock_dir / "d2c.sock"
    daemon_v2_cold = subprocess.Popen(
        ["codex", "app-server", "--listen", f"unix://{sock_v2_cold}"],
        cwd=proj, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
    )
    try:
        deadline = time.monotonic() + 15.0
        while not (sock_v2_cold.exists() or sock_v2_cold.is_symlink()):
            assert daemon_v2_cold.poll() is None and time.monotonic() < deadline
            time.sleep(0.05)
        cold_st = json.loads(
            run_cli(["codex", "app-server", "turn", "status", "--socket", str(sock_v2_cold), "--thread", child], env=env, cwd=proj).stdout
        )["result"]
        assert cold_st["loaded"] is False and cold_st["thread_status"] == "notLoaded", cold_st
        settings_before = run_cli(
            ["codex", "app-server", "thread", "settings", "--socket", str(sock_v2_cold), "--thread", child],
            env=env, cwd=proj,
        )
        assert settings_before.returncode != 0 and not settings_before.stdout
        ws_cold = LocalDaemonWs(sock_v2_cold)
        try:
            try:
                ws_cold.call("thread/resume", {"threadId": child, "excludeTurns": True})
                raise AssertionError("cold V2 child resume unexpectedly succeeded before parent resume")
            except RuntimeError as exc:
                assert "resume the parent first" in str(exc), exc
            ws_cold.call("thread/resume", {"threadId": thread_id, "excludeTurns": True})
            resumed_child = ws_cold.call("thread/resume", {"threadId": child, "excludeTurns": True})
            assert resumed_child["thread"]["id"] == child, resumed_child
        finally:
            ws_cold.close()
        settings_after = run_cli(
            ["codex", "app-server", "thread", "settings", "--socket", str(sock_v2_cold), "--thread", child],
            env=env, cwd=proj,
        )
        assert settings_after.returncode == 0, settings_after.stderr
        assert json.loads(settings_after.stdout)["result"]["thread_id"] == child
    finally:
        if daemon_v2_cold.poll() is None:
            daemon_v2_cold.send_signal(signal.SIGTERM)
            try:
                daemon_v2_cold.wait(timeout=5)
            except subprocess.TimeoutExpired:
                daemon_v2_cold.kill()
                daemon_v2_cold.wait(timeout=5)

    # Multi-agent V1 (default) mode: direct input, live steer, interrupt, and independent cold resume.
    v1_codex_home = root / "codex_home_v1"
    v1_codex_home.mkdir(mode=0o700)
    (v1_codex_home / "config.toml").write_text(
        (codex_home / "config.toml").read_text(encoding="utf-8").replace("multi_agent_v2 = true\n", ""),
        encoding="utf-8",
    )
    v1_env = dict(env, CODEX_HOME=str(v1_codex_home), CODEX_SQLITE_HOME=str(v1_codex_home))
    sock_v1 = sock_dir / "d1.sock"
    daemon_v1 = subprocess.Popen(
        ["codex", "app-server", "--listen", f"unix://{sock_v1}"],
        cwd=proj, env=v1_env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
    )
    try:
        deadline = time.monotonic() + 15.0
        while not (sock_v1.exists() or sock_v1.is_symlink()):
            assert daemon_v1.poll() is None and time.monotonic() < deadline
            time.sleep(0.05)
        ws_v1 = LocalDaemonWs(sock_v1)
        try:
            v1_parent = ws_v1.call("thread/start", {"cwd": str(proj), "ephemeral": False})["thread"]["id"]
            ws_v1.call("turn/start", {"threadId": v1_parent, "input": [{"type": "text", "text": "v1 spawn"}]})
            deadline_v1 = time.monotonic() + 10.0
            v1_child = None
            v1_child_turn = None
            while time.monotonic() < deadline_v1:
                listed = run_cli(["codex", "app-server", "subagents", "list", "--project", str(proj), v1_parent], env=v1_env, cwd=proj)
                if listed.returncode == 0 and json.loads(listed.stdout)["result"]["data"]:
                    cand = json.loads(listed.stdout)["result"]["data"][0]["id"]
                    st_res = run_cli(["codex", "app-server", "turn", "status", "--socket", str(sock_v1), "--thread", cand], env=v1_env, cwd=proj)
                    if st_res.returncode == 0:
                        st = json.loads(st_res.stdout)["result"]
                        if st.get("active_turn"):
                            v1_child = cand
                            v1_child_turn = st["active_turn"]["id"]
                            assert st["parent_thread_id"] == v1_parent, st
                            assert st["can_accept_direct_input"] is True, st
                            break
                time.sleep(0.05)
            assert v1_child is not None, "V1 child did not become active"

            # V1 allows live turn steer on running child.
            v1_steer = run_cli(
                ["codex", "app-server", "turn", "steer", "--socket", str(sock_v1),
                 "--thread", v1_child, "--turn", v1_child_turn, "v1-steer-token"],
                env=v1_env, cwd=proj,
            )
            assert v1_steer.returncode == 0, v1_steer.stderr
            v1_worker_gate.set()

            deadline_idle = time.monotonic() + 10.0
            while time.monotonic() < deadline_idle:
                st = json.loads(run_cli(["codex", "app-server", "turn", "status", "--socket", str(sock_v1), "--thread", v1_child], env=v1_env, cwd=proj).stdout)["result"]
                if st["thread_status"] == "idle":
                    break
                time.sleep(0.05)
            else:
                raise AssertionError("V1 child did not return to idle after steer")
            assert any("v1-steer-token" in json.dumps(r.body["input"]) for r in server.requests)

            # V1 allows direct turn start on idle child.
            v1_direct = run_cli(
                ["codex", f"--trace={trace_file}", "app-server", "turn", "start", "--socket", str(sock_v1),
                 "--thread", v1_child, "v1-direct-prompt"],
                env=v1_env, cwd=proj,
            )
            assert v1_direct.returncode == 0, v1_direct.stderr
            v1_direct_turn = json.loads(v1_direct.stdout)["result"]["turn_id"]
            ws_v1.wait_for_turn_event("turn/completed", v1_child, v1_direct_turn, timeout=10.0)
            assert any(
                "v1 worker ping" in json.dumps(r.body["input"]) and "v1-direct-prompt" in json.dumps(r.body["input"])
                for r in server.requests
            )

            # V1 allows turn interrupt on a running child.
            v1_int_parent = ws_v1.call("thread/start", {"cwd": str(proj), "ephemeral": False})["thread"]["id"]
            ws_v1.call("turn/start", {"threadId": v1_int_parent, "input": [{"type": "text", "text": "v1 int spawn"}]})
            deadline_vi = time.monotonic() + 10.0
            v1_int_child = None
            v1_int_turn = None
            while time.monotonic() < deadline_vi:
                listed = run_cli(["codex", "app-server", "subagents", "list", "--project", str(proj), v1_int_parent], env=v1_env, cwd=proj)
                if listed.returncode == 0 and json.loads(listed.stdout)["result"]["data"]:
                    cand = json.loads(listed.stdout)["result"]["data"][0]["id"]
                    st = json.loads(run_cli(["codex", "app-server", "turn", "status", "--socket", str(sock_v1), "--thread", cand], env=v1_env, cwd=proj).stdout)["result"]
                    if st.get("active_turn"):
                        v1_int_child = cand
                        v1_int_turn = st["active_turn"]["id"]
                        break
                time.sleep(0.05)
            assert v1_int_child is not None
            v1_int_res = run_cli(
                ["codex", "app-server", "turn", "interrupt", "--socket", str(sock_v1),
                 "--thread", v1_int_child, "--turn", v1_int_turn],
                env=v1_env, cwd=proj,
            )
            assert v1_int_res.returncode == 0, v1_int_res.stderr
            assert json.loads(v1_int_res.stdout)["result"]["terminal_status"] == "interrupted"
            v1_int_gate.set()
        finally:
            v1_worker_gate.set()
            v1_int_gate.set()
            ws_v1.close()
    finally:
        if daemon_v1.poll() is None:
            daemon_v1.send_signal(signal.SIGTERM)
            try:
                daemon_v1.wait(timeout=5)
            except subprocess.TimeoutExpired:
                daemon_v1.kill()
                daemon_v1.wait(timeout=5)

    # Fresh V1 daemon: V1 child resumes independently WITHOUT resuming parent first.
    sock_v1_cold = sock_dir / "d1c.sock"
    daemon_v1_cold = subprocess.Popen(
        ["codex", "app-server", "--listen", f"unix://{sock_v1_cold}"],
        cwd=proj, env=v1_env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
    )
    try:
        deadline = time.monotonic() + 15.0
        while not (sock_v1_cold.exists() or sock_v1_cold.is_symlink()):
            assert daemon_v1_cold.poll() is None and time.monotonic() < deadline
            time.sleep(0.05)
        ws_v1_cold = LocalDaemonWs(sock_v1_cold)
        try:
            resumed_v1_child = ws_v1_cold.call("thread/resume", {"threadId": v1_child, "excludeTurns": True})
            assert resumed_v1_child["thread"]["id"] == v1_child
            v1_settings = run_cli(
                ["codex", "app-server", "thread", "settings", "--socket", str(sock_v1_cold), "--thread", v1_child],
                env=v1_env, cwd=proj,
            )
            assert v1_settings.returncode == 0, v1_settings.stderr
            v1_cold_turn = run_cli(
                ["codex", "app-server", "turn", "start", "--socket", str(sock_v1_cold), "--thread", v1_child, "v1-cold-resume-prompt"],
                env=v1_env, cwd=proj,
            )
            assert v1_cold_turn.returncode == 0, v1_cold_turn.stderr
            ws_v1_cold.wait_for_turn_event("turn/completed", v1_child, json.loads(v1_cold_turn.stdout)["result"]["turn_id"], timeout=10.0)
            assert any("v1-cold-resume-prompt" in json.dumps(r.body["input"]) for r in server.requests)
        finally:
            ws_v1_cold.close()
    finally:
        if daemon_v1_cold.poll() is None:
            daemon_v1_cold.send_signal(signal.SIGTERM)
            try:
                daemon_v1_cold.wait(timeout=5)
            except subprocess.TimeoutExpired:
                daemon_v1_cold.kill()
                daemon_v1_cold.wait(timeout=5)

    assert not server.unexpected, f"unexpected HTTP requests: {server.unexpected}"
    assert trace_file.is_file(), "trace file was not created"
    records = [json.loads(line) for line in trace_file.read_text(encoding="utf-8").splitlines() if line.strip()]
    assert any(
        r.get("harness") == "codex"
        and r.get("binding") == "subagents.protocol.observe-activity"
        and r.get("implementation") == "daemon"
        and r.get("outcome") == "observed"
        for r in records
    ), records

print("codex_subagents_activity.py passed")
