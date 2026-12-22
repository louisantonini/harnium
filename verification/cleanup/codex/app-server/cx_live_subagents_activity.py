"""Observing live subagent activity handles client loss, unsubscribes cleanly, and leaves no residue across peers or daemon restarts."""

MEMBERS = ["subagents.protocol.observe-activity"]

import base64
from contextlib import closing, contextmanager
from dataclasses import dataclass, field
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

import verification.fixtures.codex.codex_fixture as fx_mod


BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE_ARG = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None


def collaboration_response(name: str, arguments: dict, call_id: str, response_id: str):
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


@dataclass
class SubagentTurnPlan:
    tag: str
    parent_started: threading.Event = field(default_factory=threading.Event)
    parent_hold: threading.Event = field(default_factory=threading.Event)
    worker_started: threading.Event = field(default_factory=threading.Event)
    worker_hold: threading.Event = field(default_factory=threading.Event)
    parent_post_started: threading.Event = field(default_factory=threading.Event)
    parent_post_hold: threading.Event = field(default_factory=threading.Event)

    def release_all(self):
        self.parent_hold.set()
        self.worker_hold.set()
        self.parent_post_hold.set()


class GatedSubagentServer:
    """Loopback Responses SSE server routing deterministic gated parent and worker subagent turns."""

    def __init__(self):
        self._lock = threading.Lock()
        self._plans: dict[str, SubagentTurnPlan] = {}
        self.requests: list[fx_mod.CapturedRequest] = []
        self.unexpected: list[tuple[str, str]] = []
        self._counter = 0
        self._httpd = None
        self._thread = None

    @property
    def port(self) -> int:
        return self._httpd.server_port

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self.port}"

    @property
    def base_url(self) -> str:
        return f"{self.url}/v1"

    def register_plan(self, tag: str) -> SubagentTurnPlan:
        plan = SubagentTurnPlan(tag=tag)
        with self._lock:
            self._plans[tag] = plan
        return plan

    def _next_id(self, prefix: str) -> str:
        with self._lock:
            self._counter += 1
            return f"{prefix}_{self._counter}"

    def _resolve_plan_events(self, captured: fx_mod.CapturedRequest):
        body_str = json.dumps(captured.body or {})
        user_texts = captured.input_texts(role="user")
        latest_user = user_texts[-1] if user_texts else ""
        outputs = captured.function_call_outputs()
        with self._lock:
            plans = list(self._plans.values())

        for plan in reversed(plans):
            worker_marker = f"worker-tag:{plan.tag}"
            if worker_marker in body_str and "spawn-tag:" not in body_str:
                rid = self._next_id("resp_w")
                events = fx_mod.text_response(
                    f"worker-done-{plan.tag}",
                    response_id=rid,
                    item_id=f"msg_{rid}",
                )
                return events, plan.worker_started, plan.worker_hold

        for plan in reversed(plans):
            spawn_marker = f"spawn-tag:{plan.tag}"
            if spawn_marker in latest_user:
                call_id = f"call_{plan.tag}"
                if call_id not in outputs:
                    rid = self._next_id("resp_p1")
                    events = collaboration_response(
                        "spawn_agent",
                        {
                            "task_name": f"worker_{plan.tag}",
                            "message": f"worker-tag:{plan.tag}",
                            "fork_turns": "none",
                        },
                        call_id,
                        rid,
                    )
                    return events, plan.parent_started, plan.parent_hold
                rid = self._next_id("resp_p2")
                events = fx_mod.text_response(
                    f"parent-done-{plan.tag}",
                    response_id=rid,
                    item_id=f"msg_{rid}",
                )
                return events, plan.parent_post_started, plan.parent_post_hold

        rid = self._next_id("resp_plain")
        return fx_mod.text_response("plain-ok", response_id=rid, item_id=f"msg_{rid}"), None, None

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

                events, started, hold = server._resolve_plan_events(captured)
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
                        if started is not None:
                            started.set()
                        hold.wait(timeout=15.0)
                        self.wfile.write(rest_chunk)
                        self.wfile.flush()
                    except (BrokenPipeError, ConnectionResetError, OSError):
                        if started is not None:
                            started.set()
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
        with self._lock:
            plans = list(self._plans.values())
        for plan in plans:
            plan.release_all()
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
                "clientInfo": {"name": "harnctl-cxsact-cleanup", "version": "0.1.0"},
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

    def call(self, method: str, params=None) -> dict:
        self._req_id += 1
        req_id = self._req_id
        frame = {"id": req_id, "method": method}
        if params is not None:
            frame["params"] = params
        self._send(frame)
        while True:
            msg = self._recv()
            if msg.get("id") == req_id and "method" not in msg:
                if "error" in msg:
                    raise RuntimeError(f"{method} failed: {msg['error']}")
                return msg["result"]
            if "method" in msg and "id" not in msg:
                self._notifications.append(msg)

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


_DAEMON_SEQ = 0


@contextmanager
def owned_daemon(sock_dir: Path, tmpdir: Path, proj: Path, env: dict, *, force_exit: bool = False):
    global _DAEMON_SEQ
    _DAEMON_SEQ += 1
    sock = sock_dir / f"d{_DAEMON_SEQ}.sock"
    err_log = tmpdir / f"d{_DAEMON_SEQ}.stderr"
    with err_log.open("wb") as stderr_f:
        proc = subprocess.Popen(
            ["codex", "app-server", "--listen", f"unix://{sock}"],
            cwd=proj,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=stderr_f,
        )
        try:
            deadline = time.monotonic() + 10.0
            while not sock.is_socket():
                if proc.poll() is not None:
                    detail = err_log.read_text(encoding="utf-8", errors="replace")
                    raise RuntimeError(f"daemon exited early ({proc.returncode}): {detail}")
                if time.monotonic() >= deadline:
                    raise TimeoutError("daemon socket did not appear within 10s")
                time.sleep(0.05)
            yield sock
        finally:
            if proc.poll() is None:
                if force_exit:
                    proc.kill()
                else:
                    proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)


def run_harnctl(
    proj: Path,
    env: dict,
    args: list[str],
    *,
    trace_file: Path | None = None,
    expect_ok: bool = True,
):
    trace_flags = [f"--trace={trace_file}"] if trace_file is not None else []
    res = subprocess.run(
        [str(BINARY), "codex", *trace_flags, *args],
        cwd=proj,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        timeout=20,
        text=True,
    )
    if expect_ok:
        assert res.returncode == 0, (args, res.returncode, res.stderr, res.stdout)
        return json.loads(res.stdout)
    assert res.returncode != 0 and not res.stdout, (args, res.returncode, res.stderr, res.stdout)
    return res


def spawn_activity_observer(
    proj: Path,
    env: dict,
    sock: Path,
    thread_id: str,
    *,
    turn_id: str | None = None,
    kind: str | None = None,
    timeout_ms: int = 15000,
    until_turn_end: bool = True,
    trace_file: Path | None = None,
) -> subprocess.Popen:
    trace_flags = [f"--trace={trace_file}"] if trace_file is not None else []
    cmd = [
        str(BINARY),
        "codex",
        *trace_flags,
        "app-server",
        "subagents",
        "activity",
        "--socket",
        str(sock),
        "--thread",
        thread_id,
        "--timeout-ms",
        str(timeout_ms),
    ]
    if turn_id is not None:
        cmd.extend(["--turn", turn_id])
    if kind is not None:
        cmd.extend(["--kind", kind])
    if until_turn_end:
        cmd.append("--until-turn-end")
    return subprocess.Popen(
        cmd,
        cwd=proj,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )


def terminate_child(proc: subprocess.Popen):
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=5)
    for pipe in (proc.stdout, proc.stderr):
        if pipe is not None and not pipe.closed:
            pipe.close()


def read_thread(ws: LocalDaemonWs, thread_id: str) -> dict:
    return ws.call("thread/read", {"threadId": thread_id, "includeTurns": False})["thread"]


def wait_idle(ws: LocalDaemonWs, thread_id: str, timeout: float = 15.0) -> dict:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        thread = read_thread(ws, thread_id)
        if thread["status"]["type"] == "idle":
            return thread
        time.sleep(0.05)
    raise AssertionError(f"timed out waiting for thread {thread_id} idle")


def run_plain_turn(ws: LocalDaemonWs, server: GatedSubagentServer, thread_id: str, prompt: str):
    turn_id = ws.call(
        "turn/start",
        {"threadId": thread_id, "input": [{"type": "text", "text": prompt}]},
    )["turn"]["id"]
    status = ws.wait_for_turn_event("turn/completed", thread_id, turn_id, timeout=10.0)
    assert status == "completed", (thread_id, turn_id, status)
    assert any(prompt in req.input_texts(role="user") for req in server.requests), (
        f"missing prompt {prompt!r} in loopback requests"
    )


def start_gated_subagent_turn(
    ws: LocalDaemonWs, server: GatedSubagentServer, thread_id: str, tag: str
) -> tuple[str, SubagentTurnPlan]:
    plan = server.register_plan(tag)
    turn_id = ws.call(
        "turn/start",
        {"threadId": thread_id, "input": [{"type": "text", "text": f"spawn-tag:{tag}"}]},
    )["turn"]["id"]
    assert plan.parent_started.wait(timeout=10.0), f"parent turn {tag} never reached loopback server"
    assert ws.wait_for_turn_event("turn/started", thread_id, turn_id, timeout=10.0) == "inProgress"
    return turn_id, plan


def assert_observed_activity_payload(
    payload: dict,
    *,
    thread_id: str,
    turn_id: str,
    worker_name: str,
    kind_filter: str | None = None,
) -> str:
    assert payload["meta"] == {
        "harness": "codex",
        "namespace": "app-server",
        "binding": "subagents.protocol.observe-activity",
        "implementation": "daemon",
        "outcome": "observed",
    }, payload["meta"]

    res = payload["result"]
    assert res["thread_id"] == thread_id, res
    assert res["turn_filter"] == turn_id, res
    assert res["kind_filter"] == kind_filter, res
    assert res["until_turn_end"] is True, res
    assert res["stop_reason"] == "turn_completed", res
    assert res["truncated"] is False, res
    assert res["subscription"] == {"method": "thread/resume", "exclude_turns": True, "unsubscribed": True}, res
    assert res["dropped_non_activity_count"] >= 1, res

    activities = res["activities"]
    assert len(activities) >= 1 and res["observed_count"] == len(activities), res
    started_items = [a for a in activities if a["kind"] == "started"]
    assert len(started_items) >= 1, activities
    for act in activities:
        assert act["thread_id"] == thread_id, act
        assert act["turn_id"] == turn_id, act
        assert act["method"] in ("item/started", "item/completed"), act
        assert act["phase"] in ("started", "completed"), act
        assert isinstance(act["agent_thread_id"], str) and act["agent_thread_id"], act
        assert worker_name in act["agent_path"], act
        assert act["params"]["item"]["type"] == "subAgentActivity", act
        if kind_filter is not None:
            assert act["kind"] == kind_filter, act
    return started_items[0]["agent_thread_id"]


def assert_idle_timeout_clean(proj: Path, env: dict, sock: Path, thread_id: str):
    res = run_harnctl(
        proj,
        env,
        [
            "app-server",
            "subagents",
            "activity",
            "--socket",
            str(sock),
            "--thread",
            thread_id,
            "--timeout-ms",
            "150",
        ],
    )["result"]
    assert res["stop_reason"] == "timeout", res
    assert res["initial_status"]["thread_status"] == "idle", res
    assert res["truncated"] is False, res
    assert res["subscription"] == {"method": "thread/resume", "exclude_turns": True, "unsubscribed": True}, res


with GatedSubagentServer() as server, tempfile.TemporaryDirectory(prefix="harnctl-cxsact-") as tmp:
    root = Path(tmp).resolve()
    home = root / "home"
    codex_home = root / "codex_home"
    proj = root / "proj"
    sock_dir = root / "sock"
    tmpdir = root / "tmp"
    xdg_config = root / "xdg" / "config"
    xdg_cache = root / "xdg" / "cache"
    xdg_data = root / "xdg" / "data"
    xdg_state = root / "xdg" / "state"
    for p in (home, codex_home, proj, sock_dir, tmpdir, xdg_config, xdg_cache, xdg_data, xdg_state):
        p.mkdir(parents=True, mode=0o700, exist_ok=True)

    cfg = codex_home / "config.toml"
    cfg.write_text(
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
    original_cfg = cfg.read_bytes()

    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        TMPDIR=str(tmpdir),
        CODEX_HOME=str(codex_home),
        CODEX_SQLITE_HOME=str(codex_home),
        XDG_CONFIG_HOME=str(xdg_config),
        XDG_CACHE_HOME=str(xdg_cache),
        XDG_DATA_HOME=str(xdg_data),
        XDG_STATE_HOME=str(xdg_state),
        HTTP_PROXY="http://127.0.0.1:1",
        HTTPS_PROXY="http://127.0.0.1:1",
        ALL_PROXY="http://127.0.0.1:1",
        NO_PROXY="127.0.0.1,localhost",
        http_proxy="http://127.0.0.1:1",
        https_proxy="http://127.0.0.1:1",
        all_proxy="http://127.0.0.1:1",
        no_proxy="127.0.0.1,localhost",
        TOKIO_WORKER_THREADS="2",
        NO_COLOR="1",
    )

    trace_file = TRACE_ARG if TRACE_ARG is not None else root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    # Missing socket fails closed and creates no socket file.
    missing_sock = sock_dir / "missing.sock"
    run_harnctl(
        proj,
        env,
        ["app-server", "subagents", "activity", "--socket", str(missing_sock), "--thread", "t1"],
        expect_ok=False,
    )
    assert not missing_sock.exists() and not missing_sock.is_symlink()

    for idx, forced in enumerate((False, True)):
        with owned_daemon(sock_dir, tmpdir, proj, env, force_exit=forced) as sock:
            with closing(LocalDaemonWs(sock)) as ws:
                tid = ws.call("thread/start", {"cwd": str(proj), "ephemeral": False})["thread"]["id"]
                peer = ws.call("thread/start", {"cwd": str(proj), "ephemeral": False})["thread"]["id"]

                # 1. Live subagent spawn + activity observation + concurrent peer isolation.
                live_tag = f"live_{idx}"
                t_live, plan_live = start_gated_subagent_turn(ws, server, tid, live_tag)
                kind_filter = "started" if idx == 1 else None
                obs_live = spawn_activity_observer(
                    proj,
                    env,
                    sock,
                    tid,
                    turn_id=t_live,
                    kind=kind_filter,
                    trace_file=trace_file,
                )
                try:
                    time.sleep(0.5)
                    assert obs_live.poll() is None, "observer exited before parent turn released"
                    plan_live.parent_hold.set()
                    assert plan_live.worker_started.wait(timeout=10.0), "worker subagent did not start"
                    assert plan_live.parent_post_started.wait(timeout=10.0), "parent did not enter post-spawn step"
                    assert obs_live.poll() is None, "observer exited before turn/completed"

                    # Concurrent peer turn stays unblocked and isolated while tid+subagent are active.
                    run_plain_turn(ws, server, peer, f"peer-during-live-{idx}")

                    plan_live.parent_post_hold.set()
                    out, err = obs_live.communicate(timeout=20)
                    assert obs_live.returncode == 0, err
                finally:
                    plan_live.release_all()
                    terminate_child(obs_live)

                child_id = assert_observed_activity_payload(
                    json.loads(out),
                    thread_id=tid,
                    turn_id=t_live,
                    worker_name=f"worker_{live_tag}",
                    kind_filter=kind_filter,
                )
                child_live = read_thread(ws, child_id)
                assert child_live["parentThreadId"] == tid, child_live
                assert child_live["status"]["type"] == "active", child_live
                plan_live.worker_hold.set()
                wait_idle(ws, child_id)
                assert ws.wait_for_turn_event("turn/completed", tid, t_live, timeout=10.0) == "completed"

                # 2. Abrupt observer SIGTERM mid-subagent-turn leaves daemon, threads, and unsubscription healthy.
                term_tag = f"term_{idx}"
                t_term, plan_term = start_gated_subagent_turn(ws, server, tid, term_tag)
                obs_term = spawn_activity_observer(proj, env, sock, tid, turn_id=t_term)
                try:
                    time.sleep(0.5)
                    assert obs_term.poll() is None
                    plan_term.parent_hold.set()
                    assert plan_term.worker_started.wait(timeout=10.0)
                    assert plan_term.parent_post_started.wait(timeout=10.0)
                    assert obs_term.poll() is None
                    obs_term.terminate()
                    rc = obs_term.wait(timeout=5)
                    assert rc != 0, f"expected non-zero exit on SIGTERM, got {rc}"
                finally:
                    plan_term.release_all()
                    terminate_child(obs_term)

                assert ws.wait_for_turn_event("turn/completed", tid, t_term, timeout=10.0) == "completed"
                wait_idle(ws, tid)
                run_plain_turn(ws, server, peer, f"peer-after-sigterm-{idx}")
                assert_idle_timeout_clean(proj, env, sock, tid)

                # 3. Abrupt observer SIGKILL mid-subagent-turn leaves daemon, threads, and unsubscription healthy.
                kill_tag = f"kill_{idx}"
                t_kill, plan_kill = start_gated_subagent_turn(ws, server, tid, kill_tag)
                obs_kill = spawn_activity_observer(proj, env, sock, tid, turn_id=t_kill)
                try:
                    time.sleep(0.5)
                    assert obs_kill.poll() is None
                    plan_kill.parent_hold.set()
                    assert plan_kill.worker_started.wait(timeout=10.0)
                    assert plan_kill.parent_post_started.wait(timeout=10.0)
                    assert obs_kill.poll() is None
                    obs_kill.kill()
                    rc = obs_kill.wait(timeout=5)
                    assert rc == -signal.SIGKILL, f"expected -9 on SIGKILL, got {rc}"
                finally:
                    plan_kill.release_all()
                    terminate_child(obs_kill)

                assert ws.wait_for_turn_event("turn/completed", tid, t_kill, timeout=10.0) == "completed"
                wait_idle(ws, tid)
                run_plain_turn(ws, server, peer, f"peer-after-sigkill-{idx}")
                assert_idle_timeout_clean(proj, env, sock, tid)

                # 4. Observer stdout disconnect mid-subagent-turn fails cleanly without wedging daemon or threads.
                pipe_tag = f"pipe_{idx}"
                t_pipe, plan_pipe = start_gated_subagent_turn(ws, server, tid, pipe_tag)
                obs_pipe = spawn_activity_observer(proj, env, sock, tid, turn_id=t_pipe)
                try:
                    time.sleep(0.5)
                    assert obs_pipe.poll() is None
                    plan_pipe.parent_hold.set()
                    assert plan_pipe.worker_started.wait(timeout=10.0)
                    assert plan_pipe.parent_post_started.wait(timeout=10.0)
                    assert obs_pipe.poll() is None
                    assert obs_pipe.stdout is not None
                    obs_pipe.stdout.close()
                    plan_pipe.parent_post_hold.set()
                    plan_pipe.worker_hold.set()
                    rc = obs_pipe.wait(timeout=15)
                    assert rc != 0, f"expected non-zero exit after stdout disconnect, got {rc}"
                finally:
                    plan_pipe.release_all()
                    terminate_child(obs_pipe)

                assert ws.wait_for_turn_event("turn/completed", tid, t_pipe, timeout=10.0) == "completed"
                wait_idle(ws, tid)
                run_plain_turn(ws, server, peer, f"peer-after-stdout-close-{idx}")
                assert_idle_timeout_clean(proj, env, sock, tid)

                # 5. Unknown/unloaded thread fails closed and does not alter loaded threads.
                before_loaded = ws.call("thread/loaded/list", {})["data"]
                run_harnctl(
                    proj,
                    env,
                    [
                        "app-server",
                        "subagents",
                        "activity",
                        "--socket",
                        str(sock),
                        "--thread",
                        "00000000-0000-0000-0000-000000000000",
                        "--timeout-ms",
                        "150",
                    ],
                    expect_ok=False,
                )
                assert ws.call("thread/loaded/list", {})["data"] == before_loaded

        # 6. Fresh daemon on same CODEX_HOME: clean loaded threads, fresh subagent observation works, no config/auth residue.
        with owned_daemon(sock_dir, tmpdir, proj, env, force_exit=False) as fresh_sock:
            with closing(LocalDaemonWs(fresh_sock)) as fresh_ws:
                assert fresh_ws.call("thread/loaded/list", {})["data"] == []
                fresh_tid = fresh_ws.call("thread/start", {"cwd": str(proj), "ephemeral": False})["thread"]["id"]
                fresh_tag = f"fresh_{idx}"
                t_fresh, plan_fresh = start_gated_subagent_turn(fresh_ws, server, fresh_tid, fresh_tag)
                obs_fresh = spawn_activity_observer(proj, env, fresh_sock, fresh_tid, turn_id=t_fresh)
                try:
                    time.sleep(0.5)
                    assert obs_fresh.poll() is None
                    plan_fresh.parent_hold.set()
                    assert plan_fresh.worker_started.wait(timeout=10.0)
                    assert plan_fresh.parent_post_started.wait(timeout=10.0)
                    plan_fresh.parent_post_hold.set()
                    f_out, f_err = obs_fresh.communicate(timeout=20)
                    assert obs_fresh.returncode == 0, f_err
                finally:
                    plan_fresh.release_all()
                    terminate_child(obs_fresh)

                fresh_child = assert_observed_activity_payload(
                    json.loads(f_out),
                    thread_id=fresh_tid,
                    turn_id=t_fresh,
                    worker_name=f"worker_{fresh_tag}",
                )
                plan_fresh.worker_hold.set()
                wait_idle(fresh_ws, fresh_child)
                assert fresh_ws.wait_for_turn_event("turn/completed", fresh_tid, t_fresh, timeout=10.0) == "completed"
                assert cfg.read_bytes() == original_cfg
                assert not (codex_home / "auth.json").exists()
                assert list(proj.iterdir()) == []
                assert not server.unexpected

    records = [json.loads(line) for line in trace_file.read_text(encoding="utf-8").splitlines() if line.strip()]
    assert len(records) >= 2, records
    assert all(
        r.get("harness") == "codex"
        and r.get("namespace") == "app-server"
        and r.get("binding") == "subagents.protocol.observe-activity"
        and r.get("implementation") == "daemon"
        and r.get("outcome") == "observed"
        and not r.get("controls")
        for r in records
    ), records
