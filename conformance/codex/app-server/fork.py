"""Scoped Codex App Server thread/fork verification for root, V1 child, and running/cold V2 children."""

MEMBERS = ["session.thread.fork"]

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


def namespaced_tool_call(call_id, namespace, name, arguments, response_id):
    return [
        fx_mod.ev_response_created(response_id),
        {
            "type": "response.output_item.done",
            "item": {
                "type": "function_call",
                "call_id": call_id,
                "namespace": namespace,
                "name": name,
                "arguments": json.dumps(arguments),
            },
        },
        fx_mod.ev_completed(response_id),
    ]


class GatedResponsesServer:
    """Loopback Responses SSE server routing root, child, and fork turns."""

    def __init__(self, handler_fn):
        self._handler_fn = handler_fn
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

    def clear_requests(self):
        with self._lock:
            self.requests.clear()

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

                events, hold_ev = server._handler_fn(captured)
                if hold_ev is not None:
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
                        hold_ev.wait(timeout=15.0)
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
        if self._thread is not None:
            self._thread.join(timeout=5)


class LocalDaemonWs:
    """Minimal RFC6455 client over AF_UNIX."""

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
        self.call("initialize", {"clientInfo": {"name": "codex-fork-test", "version": "0.1.0"}})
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

    def wait_for_turn_completed(self, thread_id: str, turn_id: str, timeout: float = 12.0) -> str:
        deadline = time.monotonic() + timeout
        while True:
            for idx, notif in enumerate(self._notifications):
                if notif.get("method") == "turn/completed":
                    params = notif.get("params") or {}
                    turn = params.get("turn") or {}
                    if params.get("threadId") == thread_id and turn.get("id") == turn_id:
                        self._notifications.pop(idx)
                        return turn.get("status")
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError(f"timed out waiting for turn/completed {thread_id}/{turn_id}")
            self._sock.settimeout(min(remaining, 1.0))
            try:
                msg = self._recv()
            except socket.timeout:
                continue
            if "method" in msg and "id" not in msg:
                self._notifications.append(msg)

    def close(self):
        self._sock.close()


def make_env(home: Path, codex_home: Path, tmpdir: Path) -> dict:
    return dict(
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


def write_config(codex_home: Path, server: GatedResponsesServer, projects: list[Path], *, multi_agent_v2: bool):
    proj_entries = "\n".join(f'[projects."{p}"]\ntrust_level = "trusted"\n' for p in projects)
    v2_line = "multi_agent_v2 = true\n" if multi_agent_v2 else ""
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
{v2_line}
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

{proj_entries}
""",
        encoding="utf-8",
    )


def wait_until(fn, timeout=12.0, interval=0.05):
    deadline = time.monotonic() + timeout
    while True:
        val = fn()
        if val:
            return val
        if time.monotonic() >= deadline:
            raise TimeoutError("condition timed out")
        time.sleep(interval)


def start_daemon(sock_path: Path, cwd: Path, env: dict):
    proc = subprocess.Popen(
        ["codex", "app-server", "--listen", f"unix://{sock_path}"],
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )
    deadline = time.monotonic() + 12.0
    while not (sock_path.exists() or sock_path.is_symlink()):
        if proc.poll() is not None:
            err = proc.stderr.read().decode("utf-8", errors="replace")
            raise RuntimeError(f"daemon exited early ({proc.returncode}): {err}")
        if time.monotonic() > deadline:
            raise TimeoutError("timed out waiting for daemon socket")
        time.sleep(0.05)
    return proc


def stop_daemon(proc):
    if proc.poll() is None:
        proc.send_signal(signal.SIGTERM)
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=5)


def turn_status(sock_path: Path, thread_id: str, env: dict, cwd: Path) -> dict:
    res = run_cli(["codex", "app-server", "turn", "status", "--socket", str(sock_path), "--thread", thread_id], env=env, cwd=cwd)
    assert res.returncode == 0, res.stderr
    return json.loads(res.stdout)["result"]


def wait_idle_turn(sock_path: Path, thread_id: str, env: dict, cwd: Path, previous_turn_id=None) -> str:
    def _done():
        st = turn_status(sock_path, thread_id, env, cwd)
        latest = st.get("latest_turn")
        if st["thread_status"] == "idle" and latest and latest["status"] == "completed" and latest["id"] != previous_turn_id:
            return latest["id"]
        return None
    return wait_until(_done, timeout=15.0)


def wait_idle_ephemeral_turn(sock_path: Path, thread_id: str, server: GatedResponsesServer, expected_requests: int, env: dict, cwd: Path):
    def _done():
        st = turn_status(sock_path, thread_id, env, cwd)
        if st["thread_status"] == "idle" and len(server.requests) >= expected_requests:
            return st
        return None
    return wait_until(_done, timeout=15.0)


def start_turn_and_wait(sock_path: Path, thread_id: str, prompt: str, env: dict, cwd: Path, previous_turn_id=None) -> str:
    res = run_cli(
        ["codex", "app-server", "turn", "start", "--socket", str(sock_path), "--thread", thread_id, prompt],
        env=env,
        cwd=cwd,
    )
    assert res.returncode == 0, (res.stderr, res.stdout)
    turn_id = json.loads(res.stdout)["result"]["turn_id"]
    completed_id = wait_idle_turn(sock_path, thread_id, env, cwd, previous_turn_id=previous_turn_id)
    assert completed_id == turn_id, (completed_id, turn_id)
    return turn_id


seq = [0]
seq_lock = threading.Lock()
v2_running_gate = threading.Event()


def next_rid():
    with seq_lock:
        seq[0] += 1
        return f"resp_fork_{seq[0]}"


RECEIPT_KEYS = {
    "project",
    "exclude_turns",
    "exclusions",
    "daemon",
}


def reconstruct_native_response(result: dict) -> dict:
    return {k: v for k, v in result.items() if k not in RECEIPT_KEYS}


def assert_thread_matches_oracle(actual_thread: dict, oracle_thread: dict, exclusions: list):
    """Compare harnctl thread against independent native thread/read oracle."""
    assert set(actual_thread.keys()) == set(oracle_thread.keys()), (
        set(actual_thread.keys()) ^ set(oracle_thread.keys())
    )
    for key in oracle_thread:
        if key != "turns":
            assert actual_thread[key] == oracle_thread[key], (key, actual_thread[key], oracle_thread[key])

    actual_turns = actual_thread["turns"]
    oracle_turns = oracle_thread["turns"]
    assert len(actual_turns) == len(oracle_turns), (len(actual_turns), len(oracle_turns))
    observed_exclusions = set()
    for t_idx, (at, ot) in enumerate(zip(actual_turns, oracle_turns)):
        assert set(at.keys()) == set(ot.keys()), (t_idx, set(at.keys()) ^ set(ot.keys()))
        for tk in ot:
            if tk != "items":
                assert at[tk] == ot[tk], (t_idx, tk, at[tk], ot[tk])
        assert len(at["items"]) == len(ot["items"]), (t_idx, len(at["items"]), len(ot["items"]))
        for i_idx, (ai, oi) in enumerate(zip(at["items"], ot["items"])):
            if oi.get("type") == "reasoning" and oi.get("content"):
                assert "content" not in ai, ai
                expected_keys = set(oi.keys()) - {"content"}
                assert set(ai.keys()) == expected_keys, (t_idx, i_idx, set(ai.keys()) ^ expected_keys)
                for ik in expected_keys:
                    assert ai[ik] == oi[ik], (t_idx, i_idx, ik, ai[ik], oi[ik])
                observed_exclusions.add((t_idx, ot["id"], i_idx, oi["id"], "reasoning", "content", len(oi["content"])))
            else:
                assert ai == oi, (t_idx, i_idx, ai, oi)

    actual_exclusions = {
        (
            e["turn_index"],
            e["turn_id"],
            e["item_index"],
            e["item_id"],
            e["item_type"],
            e["field"],
            e["omitted_count"],
        )
        for e in exclusions
    }
    assert actual_exclusions == observed_exclusions, (actual_exclusions, observed_exclusions)


def responder(captured):
    body_str = json.dumps(captured.body or {})
    outputs = captured.function_call_outputs()
    rid = next_rid()

    if "FORK_V1_PARENT_SPAWN" in body_str and "V1_CHILD_WORK_444" not in body_str:
        if "v1_spawn" not in outputs:
            return namespaced_tool_call(
                "v1_spawn",
                "multi_agent_v1",
                "spawn_agent",
                {"message": "V1_CHILD_WORK_444", "agent_type": "worker"},
                rid,
            ), None
        if "v1_wait" not in outputs:
            cid = json.loads(outputs["v1_spawn"])["agent_id"]
            return namespaced_tool_call(
                "v1_wait",
                "multi_agent_v1",
                "wait_agent",
                {"targets": [cid], "timeout_ms": 15000},
                rid,
            ), None
        return fx_mod.text_response("v1-parent-done", response_id=rid, item_id=f"msg_{rid}"), None

    if "V1_CHILD_WORK_444" in body_str and "FORK_V1_PARENT_SPAWN" not in body_str:
        if "V1_FORK_FOLLOWUP_445" in body_str:
            return fx_mod.text_response("v1-fork-reply-445", response_id=rid, item_id=f"msg_{rid}"), None
        return fx_mod.text_response("v1-child-reply-444", response_id=rid, item_id=f"msg_{rid}"), None

    if "FORK_V2_PARENT_SPAWN" in body_str and "V2_RUNNING_CHILD_555" not in body_str:
        if "v2_spawn" not in outputs:
            return namespaced_tool_call(
                "v2_spawn",
                "collaboration",
                "spawn_agent",
                {"task_name": "worker_fork", "message": "V2_RUNNING_CHILD_555", "fork_turns": "none"},
                rid,
            ), None
        return fx_mod.text_response("v2-parent-done", response_id=rid, item_id=f"msg_{rid}"), None

    if "V2_RUNNING_CHILD_555" in body_str and "FORK_V2_PARENT_SPAWN" not in body_str:
        if "V2_RUNNING_FORK_INPUT_666" in body_str:
            return fx_mod.text_response("v2-running-fork-reply-666", response_id=rid, item_id=f"msg_{rid}"), None
        if "V2_COLD_FORK_INPUT_777" in body_str:
            return fx_mod.text_response("v2-cold-fork-reply-777", response_id=rid, item_id=f"msg_{rid}"), None
        return fx_mod.text_response("v2-running-child-reply-555", response_id=rid, item_id=f"msg_{rid}"), v2_running_gate

    if "FORK_ROOT_SEED_111" in body_str:
        if "FORK_FOLLOWUP_333" in body_str:
            return fx_mod.text_response("fork-followup-reply-333", response_id=rid, item_id=f"msg_{rid}"), None
        if "FORK_EPHEM_334" in body_str:
            return fx_mod.text_response("fork-ephem-reply-334", response_id=rid, item_id=f"msg_{rid}"), None
        if "SOURCE_VERIFY_335" in body_str:
            return fx_mod.text_response("source-verify-reply-335", response_id=rid, item_id=f"msg_{rid}"), None
        if "FORK_ROOT_REPEAT_222" in body_str:
            return fx_mod.text_response("root-repeat-reply-222", response_id=rid, item_id=f"msg_{rid}"), None
        return [
            fx_mod.ev_response_created(rid),
            {
                "type": "response.output_item.done",
                "item": {
                    "type": "reasoning",
                    "id": "rs_root_1",
                    "summary": [{"type": "summary_text", "text": "root-visible-summary-111"}],
                    "content": [{"type": "reasoning_text", "text": "HIDDEN_REASONING_SENTINEL_111"}],
                },
            },
            fx_mod.ev_assistant_message("root-seed-reply-111", item_id=f"msg_{rid}"),
            fx_mod.ev_completed(rid),
        ], None

    return fx_mod.text_response(f"ok-{rid}", response_id=rid, item_id=f"msg_{rid}"), None


with GatedResponsesServer(responder) as server, tempfile.TemporaryDirectory(prefix="harnctl-cxfork-") as tmp:
    root = Path(tmp).resolve()
    home = root / "home"
    codex_home_v1 = root / "codex_home_v1"
    codex_home_v2 = root / "codex_home_v2"
    proj_a = root / "proj_a"
    proj_b = root / "proj_b"
    sock_dir = root / "sock"
    tmpdir = root / "tmp"
    for p in (home, codex_home_v1, codex_home_v2, proj_a, proj_b, sock_dir, tmpdir):
        p.mkdir(mode=0o700)

    write_config(codex_home_v1, server, [proj_a, proj_b], multi_agent_v2=False)
    write_config(codex_home_v2, server, [proj_a, proj_b], multi_agent_v2=True)
    env_v1 = make_env(home, codex_home_v1, tmpdir)
    env_v2 = make_env(home, codex_home_v2, tmpdir)

    trace_file = trace_arg if trace_arg is not None else root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    # 1. Help and bindings report advertise session.thread.fork accurately.
    help_res = run_cli(["codex", "--trace", "app-server", "session", "fork", "--help"], env=env_v1, cwd=proj_a)
    assert help_res.returncode == 0, help_res.stderr
    assert "Usage: app-server session fork" in help_res.stdout, help_res.stdout
    for opt in ("--socket <PATH>", "--thread <THREAD_ID>", "--project <DIR>", "--model <MODEL>", "--ephemeral", "--exclude-turns"):
        assert opt in help_res.stdout, (opt, help_res.stdout)
    assert not help_res.stderr

    caps_res = run_cli(["codex", "bindings"], env=env_v1, cwd=proj_a)
    assert caps_res.returncode == 0, caps_res.stderr
    caps = json.loads(caps_res.stdout)["result"]
    entry = caps["interfaces"]["app-server"]["session.thread.fork"]
    assert entry["implemented"] is True, entry
    assert entry["native_member"] == "session.thread.fork", entry
    assert entry["available"] is None, entry
    assert entry["requires_instance"] is True, entry
    assert entry["command"] == "app-server session fork", entry
    assert entry["implementation"]["id"] == "daemon", entry
    assert entry["implementation"]["mechanism"] == "unix-socket", entry
    assert entry["contract"]["effect"] == "edit", entry
    assert caps["commands"]["app-server session fork"] == "session.thread.fork"

    # 2. Missing socket and malformed args fail closed without auto-starting a daemon.
    missing_sock = sock_dir / "missing.sock"
    sample_uuid = "019a0000-0000-7000-8000-000000000001"
    for bad in (
        ["codex", "app-server", "session", "fork", "--socket", str(missing_sock)],
        ["codex", "app-server", "session", "fork", "--thread", sample_uuid],
        ["codex", "app-server", "session", "fork", "--socket", str(missing_sock), "--thread", "not-a-uuid"],
        ["codex", "app-server", "session", "fork", "--socket", str(missing_sock), "--thread", sample_uuid.upper()],
        ["codex", "app-server", "session", "fork", "--socket", str(missing_sock), "--thread", sample_uuid, "--model=-bad"],
        ["codex", "app-server", "session", "fork", "--socket", str(missing_sock), "--thread", sample_uuid, "--project", str(root / "no-proj")],
        ["codex", "app-server", "session", "fork", "--socket", str(missing_sock), "--thread", sample_uuid],
    ):
        res = run_cli(bad, env=env_v1, cwd=proj_a)
        assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout, res.stderr)
    assert not missing_sock.exists() and not missing_sock.is_symlink()

    # Phase 1: Root thread + V1 multi_agent_v1 child fork, independence, isolation, and direct input.
    sock_v1 = sock_dir / "v1.sock"
    daemon_v1 = start_daemon(sock_v1, proj_a, env_v1)
    try:
        ws = LocalDaemonWs(sock_v1)
        try:
            root_tid = ws.call("thread/start", {"cwd": str(proj_a), "ephemeral": False})["thread"]["id"]
            root_turn1 = start_turn_and_wait(sock_v1, root_tid, "FORK_ROOT_SEED_111", env_v1, proj_a)
            root_turn2 = start_turn_and_wait(
                sock_v1, root_tid, "FORK_ROOT_REPEAT_222", env_v1, proj_a, previous_turn_id=root_turn1
            )
            root_turn3 = start_turn_and_wait(
                sock_v1, root_tid, "FORK_ROOT_REPEAT_222", env_v1, proj_a, previous_turn_id=root_turn2
            )

            peer_tid = ws.call("thread/start", {"cwd": str(proj_b), "ephemeral": False})["thread"]["id"]
            start_turn_and_wait(sock_v1, peer_tid, "BETA_PEER_SEED_222", env_v1, proj_b)

            ephem_tid = ws.call("thread/start", {"cwd": str(proj_a), "ephemeral": True})["thread"]["id"]
        finally:
            ws.close()

        # Cross-project guard rejects peer_tid when --project proj_a is supplied without leaking proj_b.
        cross = run_cli(
            ["codex", "app-server", "session", "fork", "--socket", str(sock_v1), "--project", str(proj_a), "--thread", peer_tid],
            env=env_v1,
            cwd=proj_a,
        )
        assert cross.returncode != 0 and not cross.stdout, cross.stderr
        assert "does not belong to the requested project" in cross.stderr, cross.stderr
        assert str(proj_b) not in cross.stderr, cross.stderr
        assert "BETA_PEER_SEED_222" not in cross.stderr, cross.stderr

        # Ephemeral source thread is rejected cleanly.
        ephem_src_err = run_cli(
            ["codex", "app-server", "session", "fork", "--socket", str(sock_v1), "--thread", ephem_tid],
            env=env_v1,
            cwd=proj_a,
        )
        assert ephem_src_err.returncode != 0 and not ephem_src_err.stdout, ephem_src_err.stderr
        assert "ephemeral" in ephem_src_err.stderr.lower(), ephem_src_err.stderr

        # Non-existent valid UUID fails closed cleanly.
        missing_tid = "019a0000-0000-7000-8000-000000000000"
        missing_err = run_cli(
            ["codex", "app-server", "session", "fork", "--socket", str(sock_v1), "--thread", missing_tid],
            env=env_v1,
            cwd=proj_a,
        )
        assert missing_err.returncode != 0 and not missing_err.stdout, missing_err.stderr
        assert missing_err.stderr.strip(), missing_err.stderr

        # Fork root_tid with explicit --project and --model.
        fork_root_res = run_cli(
            [
                "codex",
                f"--trace={trace_file}",
                "app-server",
                "session",
                "fork",
                "--socket",
                str(sock_v1),
                "--project",
                str(proj_a),
                "--thread",
                root_tid,
                "--model",
                fx_mod.DEFAULT_MODEL,
            ],
            env=env_v1,
            cwd=proj_b,  # intentionally different cwd
        )
        assert fork_root_res.returncode == 0, fork_root_res.stderr
        assert not fork_root_res.stderr
        assert "HIDDEN_REASONING_SENTINEL_111" not in fork_root_res.stdout
        assert "HIDDEN_REASONING_SENTINEL_111" not in fork_root_res.stderr

        fork_root_json = json.loads(fork_root_res.stdout)
        assert fork_root_json["meta"] == dict(
            harness="codex",
            namespace="app-server",
            binding="session.thread.fork",
            implementation="daemon",
            outcome="confirmed",
        ), fork_root_json["meta"]
        fr = fork_root_json["result"]
        for redundant in (
            "thread_id",
            "forked_from_id",
            "parent_thread_id",
            "can_accept_direct_input",
            "turn_count",
            "model_provider",
            "thread_status",
        ):
            assert redundant not in fr, (redundant, fr)
        fork_root_tid = fr["thread"]["id"]
        assert fork_root_tid != root_tid
        assert fr["thread"]["forkedFromId"] == root_tid
        assert fr["thread"].get("parentThreadId") is None
        assert fr["thread"]["canAcceptDirectInput"] is True
        assert fr["thread"]["ephemeral"] is False
        assert fr["exclude_turns"] is False
        assert len(fr["thread"]["turns"]) == 3
        assert Path(fr["project"]).resolve() == proj_a
        assert fr["thread"]["path"] and Path(fr["thread"]["path"]).is_file()
        assert fr["thread"]["status"]["type"] == "idle"
        assert fr["daemon"]["version"] == REVISION
        assert fr["model"] == fx_mod.DEFAULT_MODEL

        # Verify explicit reasoning exclusion + safe summary preservation + repeated turn chronology.
        assert len(fr["exclusions"]) == 1, fr["exclusions"]
        excl = fr["exclusions"][0]
        assert excl["location"] == "thread.turns[0].items[1].content", excl
        assert excl["field"] == "content", excl
        assert excl["reason"] == "hidden_reasoning", excl
        assert excl["turn_index"] == 0, excl
        assert excl["turn_id"] == root_turn1, excl
        assert excl["item_index"] == 1, excl
        assert excl["item_id"] == "rs_root_1", excl
        assert excl["item_type"] == "reasoning", excl
        assert excl["omitted_count"] == 1, excl

        turns = fr["thread"]["turns"]
        assert [t["id"] for t in turns] == [root_turn1, root_turn2, root_turn3], turns
        assert turns[0]["items"][1]["summary"] == ["root-visible-summary-111"], turns[0]["items"][1]
        assert "content" not in turns[0]["items"][1], turns[0]["items"][1]
        # Repeated identical turns preserve multiplicity and exact ordering.
        assert turns[1]["items"][0]["content"][0]["text"] == "FORK_ROOT_REPEAT_222"
        assert turns[1]["items"][1]["text"] == "root-repeat-reply-222"
        assert turns[2]["items"][0]["content"][0]["text"] == "FORK_ROOT_REPEAT_222"
        assert turns[2]["items"][1]["text"] == "root-repeat-reply-222"

        # Independent native oracle comparison:
        # 1) Read-only thread/read on the forked thread itself verifies exact Thread + history fidelity.
        # 2) Direct thread/fork on root_tid verifies top-level ThreadForkResponse schema & fields.
        ws = LocalDaemonWs(sock_v1)
        try:
            oracle_read = ws.call("thread/read", {"threadId": fork_root_tid, "includeTurns": True})["thread"]
            assert_thread_matches_oracle(fr["thread"], oracle_read, fr["exclusions"])

            oracle_fork = ws.call(
                "thread/fork",
                {"threadId": root_tid, "ephemeral": False, "model": fx_mod.DEFAULT_MODEL},
            )
            reconstructed = reconstruct_native_response(fr)
            assert set(reconstructed.keys()) == set(oracle_fork.keys()), (
                set(reconstructed.keys()) ^ set(oracle_fork.keys())
            )
            for top_key in oracle_fork:
                if top_key != "thread":
                    assert reconstructed[top_key] == oracle_fork[top_key], (
                        top_key,
                        reconstructed[top_key],
                        oracle_fork[top_key],
                    )
        finally:
            ws.close()

        # Direct input on fork delivers inherited history + new prompt.
        server.clear_requests()
        start_turn_and_wait(sock_v1, fork_root_tid, "FORK_FOLLOWUP_333", env_v1, proj_a, previous_turn_id=root_turn3)
        fork_req_blob = json.dumps(server.requests[-1].body["input"])
        assert "FORK_ROOT_SEED_111" in fork_req_blob, fork_req_blob
        assert "root-seed-reply-111" in fork_req_blob, fork_req_blob
        assert "FORK_ROOT_REPEAT_222" in fork_req_blob, fork_req_blob
        assert "FORK_FOLLOWUP_333" in fork_req_blob, fork_req_blob

        # Source isolation: subsequent turn on root_tid sees NO fork followup prompt.
        server.clear_requests()
        start_turn_and_wait(sock_v1, root_tid, "SOURCE_VERIFY_335", env_v1, proj_a, previous_turn_id=root_turn3)
        src_req_blob = json.dumps(server.requests[-1].body["input"])
        assert "FORK_FOLLOWUP_333" not in src_req_blob, src_req_blob
        assert "fork-followup-reply-333" not in src_req_blob, src_req_blob

        # Caller-selected filtering: persisted fork with --exclude-turns omits turns explicitly.
        excl_fork_res = run_cli(
            [
                "codex",
                f"--trace={trace_file}",
                "app-server",
                "session",
                "fork",
                "--socket",
                str(sock_v1),
                "--project",
                str(proj_a),
                "--thread",
                root_tid,
                "--exclude-turns",
            ],
            env=env_v1,
            cwd=proj_a,
        )
        assert excl_fork_res.returncode == 0, excl_fork_res.stderr
        exf = json.loads(excl_fork_res.stdout)["result"]
        assert exf["thread"]["ephemeral"] is False
        assert exf["exclude_turns"] is True
        assert exf["thread"]["turns"] == []
        assert exf["exclusions"] == []
        assert exf["thread"]["path"] and Path(exf["thread"]["path"]).is_file()
        assert exf["thread"]["forkedFromId"] == root_tid

        # Ephemeral fork works (auto-sets excludeTurns: true) and accepts direct input.
        ephem_fork_res = run_cli(
            ["codex", "app-server", "session", "fork", "--socket", str(sock_v1), "--thread", root_tid, "--ephemeral"],
            env=env_v1,
            cwd=proj_a,
        )
        assert ephem_fork_res.returncode == 0, ephem_fork_res.stderr
        ef = json.loads(ephem_fork_res.stdout)["result"]
        assert ef["thread"]["ephemeral"] is True
        assert ef["exclude_turns"] is True
        assert ef["thread"]["turns"] == []
        assert ef["exclusions"] == []
        assert ef["thread"].get("path") is None
        assert ef["thread"]["canAcceptDirectInput"] is True
        server.clear_requests()
        ephem_turn = run_cli(
            ["codex", "app-server", "turn", "start", "--socket", str(sock_v1), "--thread", ef["thread"]["id"], "FORK_EPHEM_334"],
            env=env_v1,
            cwd=proj_a,
        )
        assert ephem_turn.returncode == 0, (ephem_turn.stderr, ephem_turn.stdout)
        wait_idle_ephemeral_turn(sock_v1, ef["thread"]["id"], server, 1, env_v1, proj_a)
        assert "FORK_ROOT_SEED_111" in json.dumps(server.requests[-1].body["input"])
        assert "FORK_EPHEM_334" in json.dumps(server.requests[-1].body["input"])

        # V1 child spawn + fork into independent root thread.
        ws = LocalDaemonWs(sock_v1)
        try:
            v1_parent = ws.call("thread/start", {"cwd": str(proj_a), "ephemeral": False})["thread"]["id"]
            v1_pturn = ws.call(
                "turn/start",
                {"threadId": v1_parent, "input": [{"type": "text", "text": "FORK_V1_PARENT_SPAWN"}]},
            )["turn"]["id"]
            assert ws.wait_for_turn_completed(v1_parent, v1_pturn) == "completed"
        finally:
            ws.close()

        v1_list = run_cli(["codex", "app-server", "subagents", "list", "--project", str(proj_a), v1_parent], env=env_v1, cwd=proj_a)
        assert v1_list.returncode == 0, v1_list.stderr
        v1_child = json.loads(v1_list.stdout)["result"]["data"][0]["id"]
        v1_child_turn = wait_idle_turn(sock_v1, v1_child, env_v1, proj_a)

        v1_fork_res = run_cli(
            ["codex", f"--trace={trace_file}", "app-server", "session", "fork", "--socket", str(sock_v1), "--thread", v1_child],
            env=env_v1,
            cwd=proj_a,
        )
        assert v1_fork_res.returncode == 0, v1_fork_res.stderr
        v1f = json.loads(v1_fork_res.stdout)["result"]
        assert v1f["thread"]["forkedFromId"] == v1_child
        assert v1f["thread"].get("parentThreadId") is None
        assert v1f["thread"]["canAcceptDirectInput"] is True
        assert "V1_CHILD_WORK_444" in json.dumps(v1f["thread"]["turns"])
        assert "v1-child-reply-444" in json.dumps(v1f["thread"]["turns"])

        ws = LocalDaemonWs(sock_v1)
        try:
            v1_oracle = ws.call("thread/read", {"threadId": v1f["thread"]["id"], "includeTurns": True})["thread"]
            assert_thread_matches_oracle(v1f["thread"], v1_oracle, v1f["exclusions"])
        finally:
            ws.close()

        server.clear_requests()
        start_turn_and_wait(sock_v1, v1f["thread"]["id"], "V1_FORK_FOLLOWUP_445", env_v1, proj_a, previous_turn_id=v1_child_turn)
        v1_fork_blob = json.dumps(server.requests[-1].body["input"])
        assert "V1_CHILD_WORK_444" in v1_fork_blob and "V1_FORK_FOLLOWUP_445" in v1_fork_blob

        v1_child_read = run_cli(
            ["codex", "app-server", "session", "read", "--project", str(proj_a), v1_child, "--include-turns"],
            env=env_v1,
            cwd=proj_a,
        )
        assert v1_child_read.returncode == 0, v1_child_read.stderr
        assert "V1_FORK_FOLLOWUP_445" not in v1_child_read.stdout
        assert json.loads(v1_child_read.stdout)["result"]["thread"]["parentThreadId"] == v1_parent
    finally:
        stop_daemon(daemon_v1)

    # Phase 2: V2 multi_agent_v2 running child fork + cold unloaded child fork before parent resume.
    sock_v2_live = sock_dir / "v2_live.sock"
    daemon_v2_live = start_daemon(sock_v2_live, proj_a, env_v2)
    try:
        ws = LocalDaemonWs(sock_v2_live)
        try:
            v2_parent = ws.call("thread/start", {"cwd": str(proj_a), "ephemeral": False})["thread"]["id"]
            v2_pturn = ws.call(
                "turn/start",
                {"threadId": v2_parent, "input": [{"type": "text", "text": "FORK_V2_PARENT_SPAWN"}]},
            )["turn"]["id"]
            assert ws.wait_for_turn_completed(v2_parent, v2_pturn) == "completed"
        finally:
            ws.close()

        def find_v2_child():
            r = run_cli(["codex", "app-server", "subagents", "list", "--project", str(proj_a), v2_parent], env=env_v2, cwd=proj_a)
            if r.returncode == 0:
                rows = json.loads(r.stdout)["result"]["data"]
                if rows:
                    return rows[0]["id"]
            return None

        v2_child = wait_until(find_v2_child, timeout=10.0)
        running_st = wait_until(
            lambda: (lambda s: s if s.get("active_turn") else None)(turn_status(sock_v2_live, v2_child, env_v2, proj_a)),
            timeout=10.0,
        )
        assert running_st["parent_thread_id"] == v2_parent
        assert running_st["can_accept_direct_input"] is False
        assert running_st["thread_status"] == "active"

        # Fork the V2 child WHILE its turn is actively running!
        v2_running_fork = run_cli(
            ["codex", f"--trace={trace_file}", "app-server", "session", "fork", "--socket", str(sock_v2_live), "--thread", v2_child],
            env=env_v2,
            cwd=proj_a,
        )
        assert v2_running_fork.returncode == 0, v2_running_fork.stderr
        v2rf = json.loads(v2_running_fork.stdout)["result"]
        assert v2rf["thread"]["id"] != v2_child
        assert v2rf["thread"]["forkedFromId"] == v2_child
        assert v2rf["thread"].get("parentThreadId") is None
        assert v2rf["thread"]["canAcceptDirectInput"] is True
        assert v2rf["thread"]["status"]["type"] == "idle"
        assert v2rf["thread"]["sessionId"] == v2rf["thread"]["id"]

        # Direct input on the running child's fork succeeds immediately, even while original V2 child is gated!
        server.clear_requests()
        start_turn_and_wait(sock_v2_live, v2rf["thread"]["id"], "V2_RUNNING_FORK_INPUT_666", env_v2, proj_a)
        v2_rf_blob = json.dumps(server.requests[-1].body["input"])
        assert "V2_RUNNING_CHILD_555" in v2_rf_blob and "V2_RUNNING_FORK_INPUT_666" in v2_rf_blob

        # Release the running V2 child and confirm source isolation.
        v2_running_gate.set()
        v2_child_turn = wait_idle_turn(sock_v2_live, v2_child, env_v2, proj_a)
        child_after = turn_status(sock_v2_live, v2_child, env_v2, proj_a)
        assert child_after["can_accept_direct_input"] is False
        assert child_after["parent_thread_id"] == v2_parent
    finally:
        v2_running_gate.set()
        stop_daemon(daemon_v2_live)

    # Fresh daemon: V2 child is notLoaded and parent has NOT been resumed yet.
    sock_v2_cold = sock_dir / "v2_cold.sock"
    daemon_v2_cold = start_daemon(sock_v2_cold, proj_a, env_v2)
    try:
        cold_st = turn_status(sock_v2_cold, v2_child, env_v2, proj_a)
        assert cold_st["loaded"] is False and cold_st["thread_status"] == "notLoaded", cold_st

        # Forking the unloaded V2 child succeeds BEFORE parent resume and produces an independent root thread.
        v2_cold_fork = run_cli(
            [
                "codex",
                f"--trace={trace_file}",
                "app-server",
                "session",
                "fork",
                "--socket",
                str(sock_v2_cold),
                "--project",
                str(proj_a),
                "--thread",
                v2_child,
            ],
            env=env_v2,
            cwd=proj_a,
        )
        assert v2_cold_fork.returncode == 0, v2_cold_fork.stderr
        v2cf = json.loads(v2_cold_fork.stdout)["result"]
        assert v2cf["thread"]["id"] != v2_child
        assert v2cf["thread"]["forkedFromId"] == v2_child
        assert v2cf["thread"].get("parentThreadId") is None
        assert v2cf["thread"]["canAcceptDirectInput"] is True
        assert v2cf["thread"]["status"]["type"] == "idle"
        assert len(v2cf["thread"]["turns"]) >= 1
        assert "v2-running-child-reply-555" in json.dumps(v2cf["thread"]["turns"]), v2cf["thread"]["turns"]

        ws = LocalDaemonWs(sock_v2_cold)
        try:
            v2_oracle = ws.call("thread/read", {"threadId": v2cf["thread"]["id"], "includeTurns": True})["thread"]
            assert_thread_matches_oracle(v2cf["thread"], v2_oracle, v2cf["exclusions"])
        finally:
            ws.close()

        # Direct input works on the cold child fork without ever resuming the parent!
        server.clear_requests()
        start_turn_and_wait(
            sock_v2_cold,
            v2cf["thread"]["id"],
            "V2_COLD_FORK_INPUT_777",
            env_v2,
            proj_a,
            previous_turn_id=v2_child_turn,
        )
        v2_cf_blob = json.dumps(server.requests[-1].body["input"])
        assert "V2_RUNNING_CHILD_555" in v2_cf_blob
        assert "v2-running-child-reply-555" in v2_cf_blob
        assert "V2_COLD_FORK_INPUT_777" in v2_cf_blob

        # Original V2 child remains unloaded and untouched!
        still_cold = turn_status(sock_v2_cold, v2_child, env_v2, proj_a)
        assert still_cold["loaded"] is False and still_cold["thread_status"] == "notLoaded", still_cold
        child_read = run_cli(
            ["codex", "app-server", "session", "read", "--project", str(proj_a), v2_child, "--include-turns"],
            env=env_v2,
            cwd=proj_a,
        )
        assert child_read.returncode == 0, child_read.stderr
        assert "V2_COLD_FORK_INPUT_777" not in child_read.stdout
        assert "V2_RUNNING_FORK_INPUT_666" not in child_read.stdout
    finally:
        stop_daemon(daemon_v2_cold)

    assert not server.unexpected, f"unexpected HTTP requests: {server.unexpected}"
    records = [json.loads(line) for line in trace_file.read_text(encoding="utf-8").splitlines() if line.strip()]
    assert dict(
        harness="codex",
        namespace="app-server",
        binding="session.thread.fork",
        implementation="daemon",
        outcome="confirmed",
    ) in records, records
