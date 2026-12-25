"""Loopback conformance for ACP turn streams (events, tool-calls, text) and session new/list against raw agy acp."""

MEMBERS = [
    "turn.events",
    "turn.tool-calls",
    "turn.text",
    "turn.prompt",
    "turn.steer",
    "session.close",
    "session.new",
    "session.list",
]

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import select
import shutil
import socket
import socketserver
import subprocess
import sys
import tempfile
import threading
import time


class _ReusableServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


class LoopbackGeminiServer:
    def __init__(self, secret_path: Path):
        self.secret_path = secret_path
        self.steer_second_arrived = threading.Event()
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_POST(self):
                length = int(self.headers.get("content-length", 0))
                body = json.loads(self.rfile.read(length))
                serialized = json.dumps(body.get("contents", []))
                if "flash-lite" not in self.path and "STEER_FIRST_PROBE" in serialized and "STEER_SECOND_PROBE" not in serialized:
                    chunk1 = {
                        "candidates": [
                            {"content": {"parts": [{"text": "STEER_PRE_1 "}], "role": "model"}, "index": 0}
                        ],
                    }
                    chunk2 = {
                        "candidates": [
                            {"content": {"parts": [{"text": "STEER_FIRST_END "}], "role": "model"}, "finishReason": "STOP", "index": 0}
                        ],
                        "usageMetadata": {"promptTokenCount": 5, "candidatesTokenCount": 3, "totalTokenCount": 8},
                    }
                    try:
                        self.send_response(200)
                        self.send_header("Content-Type", "text/event-stream")
                        self.send_header("Connection", "close")
                        self.end_headers()
                        self.wfile.write(f"data: {json.dumps(chunk1)}\n\n".encode("utf-8"))
                        self.wfile.flush()
                        outer.steer_second_arrived.wait(timeout=15)
                        self.wfile.write(f"data: {json.dumps(chunk2)}\n\n".encode("utf-8"))
                        self.wfile.flush()
                    except (BrokenPipeError, ConnectionResetError, OSError):
                        pass
                    return
                if "flash-lite" not in self.path and "STEER_SECOND_PROBE" in serialized:
                    outer.steer_second_arrived.set()
                parts = outer._reply_parts(self.path, body)
                chunk = {
                    "candidates": [
                        {"content": {"parts": parts, "role": "model"}, "finishReason": "STOP", "index": 0}
                    ],
                    "usageMetadata": {"promptTokenCount": 11, "candidatesTokenCount": 4, "totalTokenCount": 15},
                }
                payload = f"data: {json.dumps(chunk)}\n\n".encode("utf-8")
                try:
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Content-Length", str(len(payload)))
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.wfile.write(payload)
                    self.wfile.flush()
                except (BrokenPipeError, ConnectionResetError, OSError):
                    pass

            def log_message(self, *args):
                pass

        self._server = _ReusableServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    def _reply_parts(self, path: str, body: dict) -> list[dict]:
        if "flash-lite" in path:
            return [{"text": "title"}]
        contents = body.get("contents", [])
        serialized = json.dumps(contents)
        fr_count = sum(1 for c in contents for p in c.get("parts", []) if "functionResponse" in p)
        if "STREAM_TEXT_PROBE" in serialized:
            return [
                {"thought": True, "text": "STREAM_SECRET_THOUGHT"},
                {"text": "STREAM_HELLO_"},
                {"text": "WORLD"},
            ]
        if "EVENTS_TOOL_PROBE" in serialized:
            if fr_count == 0:
                return [
                    {"thought": True, "text": "EVENTS_SECRET_THOUGHT"},
                    {"functionCall": {"name": "read_file", "args": {"Path": str(self.secret_path)}}},
                ]
            return [{"text": "EVENTS_TOOL_DONE"}]
        if "STEER_SECOND_PROBE" in serialized:
            return [
                {"thought": True, "text": "STEER_SECRET_THOUGHT"},
                {"text": "STEER_POST_2"},
            ]
        return [{"text": "DEFAULT_OK"}]

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_port}"

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self._server.shutdown()
        self._server.server_close()


class _WireTCPServer(socketserver.ThreadingMixIn, socketserver.TCPServer):
    allow_reuse_address = True
    daemon_threads = True


class WireCaptureServer:
    """In-memory ACP JSON-RPC wire frame collector (never writes frames to disk)."""

    def __init__(self):
        self.frames: list[tuple[str, dict]] = []
        self._cond = threading.Condition()
        self._active = 0
        outer = self

        class Handler(socketserver.StreamRequestHandler):
            def handle(self):
                with outer._cond:
                    outer._active += 1
                try:
                    for raw in self.rfile:
                        text = raw.decode("utf-8", errors="strict").strip()
                        if not text:
                            continue
                        rec = json.loads(text)
                        with outer._cond:
                            outer.frames.append((rec["dir"], rec["msg"]))
                finally:
                    with outer._cond:
                        outer._active -= 1
                        outer._cond.notify_all()

        self._server = _WireTCPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    @property
    def addr(self) -> str:
        return f"127.0.0.1:{self._server.server_address[1]}"

    def wait_drained(self, timeout: float = 5.0):
        deadline = time.monotonic() + timeout
        with self._cond:
            while self._active > 0:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise TimeoutError("wire capture connection did not drain")
                self._cond.wait(timeout=remaining)

    def reset(self) -> list[tuple[str, dict]]:
        self.wait_drained()
        with self._cond:
            self.frames.clear()
            return self.frames

    def snapshot(self) -> list[tuple[str, dict]]:
        self.wait_drained()
        with self._cond:
            return list(self.frames)

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self._server.shutdown()
        self._server.server_close()


def install_agy_shim(shim_dir: Path, real_agy: str) -> Path:
    shim_path = shim_dir / "agy"
    shim_path.write_text(
        f"""#!{sys.executable}
import json, os, signal, socket, subprocess, sys, threading

real_agy = {real_agy!r}
wire_addr = os.environ.get("HARNCTL_WIRE_ADDR")
if len(sys.argv) < 2 or sys.argv[1] != "acp" or not wire_addr:
    os.execv(real_agy, [real_agy, *sys.argv[1:]])

host, port = wire_addr.rsplit(":", 1)
sock = socket.create_connection((host, int(port)), timeout=10)
proc = subprocess.Popen(
    [real_agy, *sys.argv[1:]],
    stdin=subprocess.PIPE,
    stdout=subprocess.PIPE,
    stderr=sys.stderr,
    bufsize=0,
)
signal.signal(signal.SIGTERM, lambda *_: proc.terminate())
sock_lock = threading.Lock()

def send_wire(direction, line):
    text = line.decode("utf-8", errors="strict").strip()
    if not text:
        return
    payload = (json.dumps({{"dir": direction, "msg": json.loads(text)}}) + "\\n").encode("utf-8")
    with sock_lock:
        sock.sendall(payload)

def pump(src, dst, direction):
    try:
        while True:
            line = src.readline()
            if not line:
                break
            send_wire(direction, line)
            dst.write(line)
            dst.flush()
    except OSError:
        pass
    finally:
        try:
            dst.close()
        except OSError:
            pass

t_in = threading.Thread(target=pump, args=(sys.stdin.buffer, proc.stdin, "tx"), daemon=True)
t_out = threading.Thread(target=pump, args=(proc.stdout, sys.stdout.buffer, "rx"), daemon=True)
t_in.start()
t_out.start()
try:
    rc = proc.wait()
    t_out.join(timeout=5)
finally:
    if proc.poll() is None:
        proc.kill()
        proc.wait(timeout=5)
    try:
        sock.close()
    except OSError:
        pass
sys.exit(rc)
""",
        encoding="utf-8",
    )
    shim_path.chmod(0o755)
    return shim_path


def extract_rpcs(frames: list[tuple[str, dict]]) -> list[dict]:
    pending: dict[object, dict] = {}
    done: list[dict] = []
    for idx, (direction, msg) in enumerate(frames):
        if direction == "tx" and "method" in msg and "id" in msg:
            pending[msg["id"]] = {
                "id": msg["id"],
                "method": msg["method"],
                "params": msg.get("params") or {},
                "tx_idx": idx,
            }
        elif direction == "rx" and "id" in msg and msg["id"] in pending:
            entry = pending.pop(msg["id"])
            entry["rx_idx"] = idx
            entry["result"] = msg.get("result")
            entry["error"] = msg.get("error")
            done.append(entry)
    return done


def prompt_wire_updates(frames: list[tuple[str, dict]], rpcs: list[dict], session_id: str, *, allow_incomplete: bool = False) -> list[dict]:
    setup_rpcs = [r for r in rpcs if r["method"] in ("session/new", "session/resume")]
    start_idx = setup_rpcs[-1]["rx_idx"] + 1 if setup_rpcs else 0
    prompt_rpcs = [r for r in rpcs if r["method"] == "session/prompt"]
    if prompt_rpcs:
        end_idx = prompt_rpcs[-1]["rx_idx"]
    elif allow_incomplete:
        end_idx = len(frames)
    else:
        raise AssertionError(f"missing session/prompt response in wire trace: {rpcs}")
    updates: list[dict] = []
    for direction, msg in frames[start_idx:end_idx]:
        if direction == "rx" and msg.get("method") == "session/update":
            params = msg.get("params") or {}
            if params.get("sessionId") == session_id:
                updates.append(params["update"])
    return updates


def assert_events_match_wire(ev_rows: list[dict], sid: str, raw_updates: list[dict], raw_prompt_res: dict, *, tools: bool) -> None:
    assert all(r["session_id"] == sid for r in ev_rows), ev_rows
    expected: list[dict] = [{"event": "session_created"}]
    active_emitted = False
    for seq, u in enumerate(raw_updates):
        if not active_emitted:
            expected.append({"event": "turn_active"})
            active_emitted = True
        kind = u["sessionUpdate"]
        if kind == "agent_message_chunk":
            continue
        if kind == "agent_thought_chunk":
            expected.append({
                "event": "agent_thought_chunk",
                "seq": seq,
                "redacted": True,
                "redacted_reason": "hidden_reasoning",
            })
        elif kind == "user_message_chunk":
            expected.append({
                "event": "user_message_chunk",
                "seq": seq,
                "redacted": True,
            })
        elif kind in ("tool_call", "tool_call_update"):
            if tools:
                expected.append({
                    "event": kind,
                    "seq": seq,
                    "tool_call_id": u["toolCallId"],
                    "name": u.get("name"),
                    "kind": u.get("kind"),
                    "status": u.get("status"),
                    "redacted": True,
                })
        elif kind == "usage_update":
            if u.get("used") is not None and u.get("size") is not None:
                ev = {"event": "context", "seq": seq, "used": u["used"], "size": u["size"]}
            else:
                ev = {"event": "usage_update", "seq": seq, "used": u.get("used"), "size": u.get("size")}
            if "cost" in u:
                ev["cost"] = u["cost"]
            if "_meta" in u:
                ev["meta"] = u["_meta"]
            expected.append(ev)
        elif kind == "current_mode_update":
            expected.append({"event": "current_mode_update", "seq": seq, "current_mode_id": u["currentModeId"]})
        else:
            expected.append({"event": kind, "seq": seq})
    end_ev = {"event": "turn_completed", "stop_reason": raw_prompt_res["stopReason"]}
    if "usage" in raw_prompt_res:
        end_ev["usage"] = raw_prompt_res["usage"]
    if "_meta" in raw_prompt_res:
        end_ev["meta"] = raw_prompt_res["_meta"]
    expected.append(end_ev)

    assert len(ev_rows) == len(expected), (len(ev_rows), len(expected), ev_rows, expected)
    for actual, exp in zip(ev_rows, expected):
        for k, v in exp.items():
            assert actual.get(k) == v, (k, actual, exp)
        if exp["event"] in ("agent_thought_chunk", "user_message_chunk"):
            assert "content" in actual["redacted_fields"], actual


def raw_rpc_sequence(real_agy: str, env: dict[str, str], cwd: Path, calls: list[tuple[str, dict]]) -> list[tuple[dict, list[dict]]]:
    with subprocess.Popen(
        [real_agy, "acp", "--disable-telemetry"],
        cwd=cwd,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        bufsize=0,
    ) as proc:
        try:
            assert proc.stdin is not None and proc.stdout is not None
            outputs: list[tuple[dict, list[dict]]] = []
            for req_id, (method, params) in enumerate(calls, start=1):
                proc.stdin.write((json.dumps({"jsonrpc": "2.0", "id": req_id, "method": method, "params": params}) + "\n").encode())
                proc.stdin.flush()
                notes: list[dict] = []
                deadline = time.monotonic() + 25
                while time.monotonic() < deadline:
                    if select.select([proc.stdout], [], [], max(0.05, deadline - time.monotonic()))[0]:
                        line = proc.stdout.readline().decode()
                        if not line:
                            break
                        msg = json.loads(line)
                        if msg.get("id") == req_id:
                            outputs.append((msg["result"], notes))
                            break
                        notes.append(msg)
                else:
                    raise TimeoutError(f"raw agy acp {method} timed out")
            return outputs
        finally:
            if proc.stdin:
                proc.stdin.close()
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5)


real_agy = shutil.which("agy")
assert real_agy, "agy executable not found on PATH"

binary = Path(sys.argv[1]).resolve()
cli = [binary, "antigravity", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]

with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    home, tmp, project, other, shim_dir = (
        root / "home", root / "tmp", root / "project", root / "other", root / "shim"
    )
    for d in (home, tmp, project, other, shim_dir):
        d.mkdir()
    install_agy_shim(shim_dir, real_agy)
    secret_file = project / "secret_note.txt"
    secret_file.write_text("SECRET_FILE_BODY_Z9\n", encoding="utf-8")

    with LoopbackGeminiServer(secret_file) as srv, WireCaptureServer() as wire:
        base_env = {
            "PATH": os.environ["PATH"],
            "HOME": str(home),
            "XDG_CONFIG_HOME": str(home),
            "XDG_CACHE_HOME": str(home),
            "TMPDIR": str(tmp),
            "BROWSER": "/usr/bin/false",
            "GEMINI_API_KEY": "dummy-test-key",
            "GOOGLE_GEMINI_BASE_URL": srv.url,
            "GEMINI_API_BASE_URL": srv.url,
            "HTTP_PROXY": "http://127.0.0.1:1",
            "HTTPS_PROXY": "http://127.0.0.1:1",
            "ALL_PROXY": "http://127.0.0.1:1",
            "NO_PROXY": "127.0.0.1,localhost",
        }
        shim_env = {
            **base_env,
            "PATH": f"{shim_dir}{os.pathsep}{base_env['PATH']}",
            "HARNCTL_WIRE_ADDR": wire.addr,
        }
        raw_rpc_sequence(
            real_agy,
            base_env,
            home,
            [
                ("initialize", {"protocolVersion": 1, "clientCapabilities": {}}),
                ("authenticate", {"methodId": "gemini-api-key"}),
            ],
        )

        def run_cli(*args):
            wire.reset()
            proc = subprocess.run(
                [*cli, *args],
                env=shim_env,
                cwd=root,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=45,
                check=True,
            )
            frames = wire.snapshot()
            return proc, frames, extract_rpcs(frames)

        # 1. session.new exact same-execution parity with agy acp session/new
        new_proc, _, new_rpcs = run_cli("acp", "session", "new", "--project", project)
        raw_new_rpc = next(r for r in new_rpcs if r["method"] == "session/new")
        assert raw_new_rpc["params"]["cwd"] == str(project)
        raw_new_res = raw_new_rpc["result"]
        new_res = json.loads(new_proc.stdout)["result"]
        assert new_res["session_id"] == raw_new_res["sessionId"]
        assert new_res["project"] == str(project)
        assert new_res["model"] == (raw_new_res.get("models") or {}).get("currentModelId")
        assert new_res["mode"] == (raw_new_res.get("modes") or {}).get("currentModeId")
        assert new_res["models"] == raw_new_res.get("models")
        assert new_res["modes"] == raw_new_res.get("modes")
        assert new_res["config_options"] == raw_new_res.get("configOptions")
        assert new_res["meta"] == raw_new_res.get("_meta")
        known_session_keys = {"sessionId", "models", "modes", "configOptions", "_meta"}
        assert new_res["extra"] == ({k: v for k, v in raw_new_res.items() if k not in known_session_keys} or None)

        # 2. turn.events + turn.tool-calls exact same-execution parity against agy acp wire updates
        ev_proc, ev_frames, ev_rpcs = run_cli(
            "acp", "turn", "events", "--tools", "--project", project, "--text", "EVENTS_TOOL_PROBE"
        )
        assert "EVENTS_SECRET_THOUGHT" not in ev_proc.stdout
        assert "SECRET_FILE_BODY_Z9" not in ev_proc.stdout
        assert "secret_note.txt" not in ev_proc.stdout
        ev_rows = [json.loads(line)["result"] for line in ev_proc.stdout.splitlines() if line.strip()]
        ev_sid = next(r for r in ev_rpcs if r["method"] == "session/new")["result"]["sessionId"]
        ev_raw_updates = prompt_wire_updates(ev_frames, ev_rpcs, ev_sid)
        ev_raw_prompt_res = next(r for r in ev_rpcs if r["method"] == "session/prompt")["result"]
        ev_raw_kinds = [u["sessionUpdate"] for u in ev_raw_updates]
        assert "agent_thought_chunk" in ev_raw_kinds and "tool_call" in ev_raw_kinds, ev_raw_kinds
        assert_events_match_wire(ev_rows, ev_sid, ev_raw_updates, ev_raw_prompt_res, tools=True)
        tc_ev = next(r for r in ev_rows if r["event"] == "tool_call")
        assert tc_ev["name"] == "read_file" and tc_ev["redacted"] is True, tc_ev
        assert any(
            r.get("event") in ("tool_call", "tool_call_update")
            and r.get("tool_call_id") == tc_ev["tool_call_id"]
            and r.get("status") == "completed"
            for r in ev_rows
        ), ev_rows

        # 2b. turn.prompt (acp turn start) exact same-execution parity against wire session/update notifications
        prompt_proc, prompt_frames, prompt_rpcs = run_cli(
            "acp", "turn", "start", "--project", project, "--include-context", "--text", "EVENTS_TOOL_PROBE"
        )
        assert "EVENTS_SECRET_THOUGHT" not in prompt_proc.stdout
        assert "SECRET_FILE_BODY_Z9" not in prompt_proc.stdout
        assert "secret_note.txt" not in prompt_proc.stdout
        prompt_res = json.loads(prompt_proc.stdout)["result"]
        prompt_new_res = next(r for r in prompt_rpcs if r["method"] == "session/new")["result"]
        prompt_sid = prompt_new_res["sessionId"]
        raw_prompt_updates = prompt_wire_updates(prompt_frames, prompt_rpcs, prompt_sid)
        raw_prompt_res = next(r for r in prompt_rpcs if r["method"] == "session/prompt")["result"]
        raw_kinds = [u["sessionUpdate"] for u in raw_prompt_updates]
        assert "agent_thought_chunk" in raw_kinds and "tool_call" in raw_kinds, raw_kinds

        assert prompt_res["session_id"] == prompt_sid
        assert prompt_res["stop_reason"] == raw_prompt_res["stopReason"]
        assert prompt_res.get("usage") == raw_prompt_res.get("usage")
        assert prompt_res.get("response_meta") == raw_prompt_res.get("_meta")
        assert prompt_res["session_state"] == {
            "models": prompt_new_res.get("models"),
            "modes": prompt_new_res.get("modes"),
            "config_options": prompt_new_res.get("configOptions"),
            "meta": prompt_new_res.get("_meta"),
        }
        prompt_updates = prompt_res["turn_updates"]
        assert prompt_res["updates"] == len(prompt_updates) == len(raw_prompt_updates), (
            prompt_res["updates"], len(prompt_updates), len(raw_prompt_updates)
        )
        prompt_kinds = [u["session_update"] for u in prompt_updates]
        assert prompt_kinds == raw_kinds, (prompt_kinds, raw_kinds)
        assert [u["seq"] for u in prompt_updates] == list(range(len(raw_prompt_updates)))
        for actual_u, raw_u in zip(prompt_updates, raw_prompt_updates):
            kind = raw_u["sessionUpdate"]
            if kind == "agent_message_chunk":
                assert actual_u["content"] == raw_u["content"]
            elif kind == "agent_thought_chunk":
                assert actual_u["redacted"] is True and actual_u["redacted_reason"] == "hidden_reasoning"
                assert actual_u["text_bytes"] == len((raw_u.get("content") or {}).get("text", "").encode("utf-8"))
            elif kind == "usage_update":
                assert actual_u["used"] == raw_u.get("used") and actual_u["size"] == raw_u.get("size")
                assert actual_u["cost"] == raw_u.get("cost") and actual_u["meta"] == raw_u.get("_meta")
            elif kind in ("tool_call", "tool_call_update"):
                assert actual_u["tool_call_id"] == raw_u["toolCallId"]
                assert actual_u["name"] == raw_u.get("name")
                assert actual_u["kind"] == raw_u.get("kind")
                assert actual_u["status"] == raw_u.get("status")
                assert actual_u["redacted"] is True
        expected_prompt_text = "".join(
            u["content"]["text"]
            for u in raw_prompt_updates
            if u["sessionUpdate"] == "agent_message_chunk" and isinstance((u.get("content") or {}).get("text"), str)
        )
        assert prompt_res["text"] == expected_prompt_text
        expected_usage_updates = [u for u in raw_prompt_updates if u["sessionUpdate"] == "usage_update"]
        assert prompt_res["usage_updates"] == expected_usage_updates
        thought_bytes = sum(
            len((u.get("content") or {}).get("text", "").encode("utf-8"))
            for u in raw_prompt_updates
            if u["sessionUpdate"] == "agent_thought_chunk"
        )
        assert prompt_res["omitted"]["agent_thought_chunk"]["omitted"] is True
        assert prompt_res["omitted"]["agent_thought_chunk"]["count"] == raw_kinds.count("agent_thought_chunk")
        assert prompt_res["omitted"]["agent_thought_chunk"]["bytes"] == thought_bytes
        assert prompt_res["omitted"]["agent_thought_chunk"]["reason"] == "hidden_reasoning"
        expected_tools = [
            (seq, u)
            for seq, u in enumerate(raw_prompt_updates)
            if u["sessionUpdate"] in ("tool_call", "tool_call_update")
        ]
        assert len(prompt_res["tool_calls"]) == len(expected_tools)
        for tc_out, (seq, raw_tc) in zip(prompt_res["tool_calls"], expected_tools):
            assert tc_out["seq"] == seq
            assert tc_out["event"] == raw_tc["sessionUpdate"]
            assert tc_out["tool_call_id"] == raw_tc["toolCallId"]
            assert tc_out["name"] == raw_tc.get("name")
            assert tc_out["status"] == raw_tc.get("status")
            assert tc_out["redacted"] is True
        assert any(tc["name"] == "read_file" and tc["status"] == "completed" for tc in prompt_res["tool_calls"])

        # 2c. session.close (acp turn events --close) exact same-execution parity
        close_proc, close_frames, close_rpcs = run_cli(
            "acp", "turn", "events", "--close", "--project", project, "--text", "DEFAULT_OK"
        )
        close_rows = [json.loads(line)["result"] for line in close_proc.stdout.splitlines() if line.strip()]
        close_sid = next(r for r in close_rpcs if r["method"] == "session/new")["result"]["sessionId"]
        close_raw_updates = prompt_wire_updates(close_frames, close_rpcs, close_sid)
        close_raw_prompt_res = next(r for r in close_rpcs if r["method"] == "session/prompt")["result"]
        close_rpc = next(r for r in close_rpcs if r["method"] == "session/close")
        assert close_rpc["params"]["sessionId"] == close_sid
        assert_events_match_wire(close_rows[:-1], close_sid, close_raw_updates, close_raw_prompt_res, tools=False)
        assert close_rows[-1]["event"] == "session_closed" and close_rows[-1]["session_id"] == close_sid
        assert close_rows[-1].get("meta") == close_rpc["result"].get("_meta")

        # 2d. turn.steer exact same-execution parity for boundary attribution, updates, thought omissions, and usage
        steer_proc, steer_frames, steer_rpcs = run_cli(
            "acp", "turn", "steer", "--project", project, "--text", "STEER_FIRST_PROBE", "--steer", "STEER_SECOND_PROBE"
        )
        assert "STEER_SECRET_THOUGHT" not in steer_proc.stdout
        steer_res = json.loads(steer_proc.stdout)["result"]
        steer_sid = next(r for r in steer_rpcs if r["method"] == "session/new")["result"]["sessionId"]
        steer_prompt_rpcs = [r for r in steer_rpcs if r["method"] == "session/prompt"]
        assert len(steer_prompt_rpcs) == 2
        steer_first_res, steer_second_res = steer_prompt_rpcs[0]["result"], steer_prompt_rpcs[1]["result"]
        steer_raw_updates = prompt_wire_updates(steer_frames, steer_rpcs, steer_sid)
        steer_raw_kinds = [u["sessionUpdate"] for u in steer_raw_updates]
        assert steer_res["session_id"] == steer_sid
        assert steer_res["stop_reason"] == steer_first_res["stopReason"]
        assert steer_res["steer_stop_reason"] == steer_second_res["stopReason"]
        assert steer_res.get("usage") == steer_first_res.get("usage")
        assert steer_res.get("steer_usage") == steer_second_res.get("usage")
        assert steer_res.get("response_meta") == steer_first_res.get("_meta")
        assert steer_res.get("steer_response_meta") == steer_second_res.get("_meta")
        assert "STEER_PRE_1" in steer_res["pre_steer_text"]
        assert "STEER_POST_2" in steer_res["post_steer_text"]
        assert steer_res["text"] == steer_res["pre_steer_text"] + steer_res["post_steer_text"]
        assert steer_res["text"] == "".join(
            u["content"]["text"]
            for u in steer_raw_updates
            if u["sessionUpdate"] == "agent_message_chunk" and isinstance((u.get("content") or {}).get("text"), str)
        )
        assert steer_res["steer_boundary"]["trigger_update_index"] is not None
        assert steer_res["updates"] == len(steer_res["turn_updates"]) == len(steer_raw_updates)
        assert [u["seq"] for u in steer_res["turn_updates"]] == list(range(len(steer_raw_updates)))
        assert [u["session_update"] for u in steer_res["turn_updates"]] == steer_raw_kinds
        assert steer_res["usage_updates"] == [u for u in steer_raw_updates if u["sessionUpdate"] == "usage_update"]
        assert steer_res["omitted"]["agent_thought_chunk"]["omitted"] is True
        assert steer_res["omitted"]["agent_thought_chunk"]["count"] == steer_raw_kinds.count("agent_thought_chunk")
        assert steer_res["omitted"]["agent_thought_chunk"]["bytes"] == sum(
            len((u.get("content") or {}).get("text", "").encode("utf-8"))
            for u in steer_raw_updates
            if u["sessionUpdate"] == "agent_thought_chunk"
        )
        assert steer_res["truncated"] is False and steer_res["truncation_reason"] is None

        # 3. turn.text (acp turn stream) exact same-execution parity and --max-chunks truncation
        stream_proc, stream_frames, stream_rpcs = run_cli(
            "acp", "turn", "stream", "--project", project, "--text", "STREAM_TEXT_PROBE"
        )
        assert "STREAM_SECRET_THOUGHT" not in stream_proc.stdout
        stream_rows = [json.loads(line)["result"] for line in stream_proc.stdout.splitlines() if line.strip()]
        stream_sid = next(r for r in stream_rpcs if r["method"] == "session/new")["result"]["sessionId"]
        stream_raw_updates = prompt_wire_updates(stream_frames, stream_rpcs, stream_sid)
        stream_raw_res = next(r for r in stream_rpcs if r["method"] == "session/prompt")["result"]
        assert any(u["sessionUpdate"] == "agent_thought_chunk" for u in stream_raw_updates), stream_raw_updates
        wire_text_chunks = [
            u["content"]["text"]
            for u in stream_raw_updates
            if u["sessionUpdate"] == "agent_message_chunk" and (u.get("content") or {}).get("text")
        ]
        chunks = [r for r in stream_rows if r["event"] == "chunk"]
        complete = stream_rows[-1]
        assert all(r["session_id"] == stream_sid for r in stream_rows)
        assert [c["text"] for c in chunks] == wire_text_chunks
        assert [c["seq"] for c in chunks] == list(range(1, len(wire_text_chunks) + 1))
        assert "".join(c["text"] for c in chunks) == "STREAM_HELLO_WORLD"
        assert complete["event"] == "complete"
        assert complete["chunks"] == len(chunks) == len(wire_text_chunks)
        assert complete["bytes"] == len("STREAM_HELLO_WORLD")
        assert complete["stop_reason"] == stream_raw_res["stopReason"]
        assert complete.get("usage") == stream_raw_res.get("usage"), (complete, stream_raw_res)
        assert complete.get("meta") == stream_raw_res.get("_meta"), (complete, stream_raw_res)

        trunc_proc, trunc_frames, trunc_rpcs = run_cli(
            "acp", "turn", "stream", "--project", project, "--max-chunks", "1", "--text", "STREAM_TEXT_PROBE"
        )
        trunc_rows = [json.loads(line)["result"] for line in trunc_proc.stdout.splitlines() if line.strip()]
        trunc_sid = next(r for r in trunc_rpcs if r["method"] == "session/new")["result"]["sessionId"]
        trunc_raw_updates = prompt_wire_updates(trunc_frames, trunc_rpcs, trunc_sid, allow_incomplete=True)
        first_wire_text = next(
            u["content"]["text"]
            for u in trunc_raw_updates
            if u["sessionUpdate"] == "agent_message_chunk" and (u.get("content") or {}).get("text")
        )
        trunc_chunks = [r for r in trunc_rows if r["event"] == "chunk"]
        assert len(trunc_chunks) == 1 and trunc_chunks[0]["text"] == first_wire_text
        assert trunc_rows[-1]["event"] == "truncated" and trunc_rows[-1]["reason"] == "max_chunks"
        assert trunc_rows[-1]["chunks"] == 1 and trunc_rows[-1]["bytes"] == len(first_wire_text.encode("utf-8"))

        # 4. session.list exact same-execution parity (filtered to exact project) and exclusion count
        run_cli("acp", "turn", "start", "--project", other, "--text", "OTHER_PROJ_MARKER")
        list_proc, _, list_rpcs = run_cli("acp", "session", "list", "--project", project)
        raw_list_res = next(r for r in list_rpcs if r["method"] == "session/list")["result"]
        list_res = json.loads(list_proc.stdout)["result"]
        expected_sessions = [s for s in raw_list_res["sessions"] if s["cwd"] == str(project)]
        assert [s["id"] for s in list_res["sessions"]] == [s["sessionId"] for s in expected_sessions]
        for act_s, raw_s in zip(list_res["sessions"], expected_sessions):
            assert act_s["cwd"] == raw_s["cwd"]
            assert act_s["title"] == raw_s.get("title")
            assert act_s["updated_at"] == raw_s.get("updatedAt")
            assert act_s["meta"] == raw_s.get("_meta")
        # Some AGY versions already scope session/list to the requested directory.
        assert expected_sessions and all(s["cwd"] != str(other) for s in list_res["sessions"])
        assert list_res["excluded_count"] == len(raw_list_res["sessions"]) - len(expected_sessions)
        assert list_res["next_cursor"] == raw_list_res.get("nextCursor")
        assert list_res["meta"] == raw_list_res.get("_meta")

print("AGY live loopback conformance for turn streams, tool calls, session new/list passed.")
