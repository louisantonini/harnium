"""Cleanup check for Claude runtime subagent.send-message across TUI and headless stream-json."""

MEMBERS = ["subagent.send-message"]

import base64
from contextlib import contextmanager
import errno
import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import queue
import re
import select
import signal
import socket
import stat
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time

sys.dont_write_bytecode = True

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE_ARG = Path(sys.argv[2]).resolve(strict=True) if len(sys.argv) > 2 else None
REVISION = os.environ.get("HARNCTL_TARGET_REVISION") or "2.1.332"
HARNCTL_RAW = [str(BINARY), "claude"]
SCRIPT_DEADLINE_S = 180
READY_TIMEOUT_S = 20.0
MARKER_RE = re.compile(r"CU_MSG_[A-Z0-9_]+")


def harnctl_with_trace(trace_path: Path) -> list[str]:
    return [str(BINARY), "claude", f"--trace={trace_path}"]


def snap(root: Path, *, include_sock: bool = False) -> dict[Path, tuple[int, str | bytes | None]]:
    out: dict[Path, tuple[int, str | bytes | None]] = {}
    for p in sorted(root.rglob("*")):
        if not include_sock and p.name.endswith(".sock"):
            continue
        st = p.lstat()
        data = os.readlink(p) if p.is_symlink() else p.read_bytes() if p.is_file() else None
        out[p.relative_to(root)] = (st.st_mode, data)
    return out


class SubagentSendCleanupServer:
    """Loopback Anthropic Messages SSE server for TUI and headless subagent send cleanup."""

    def __init__(self):
        self.lock = threading.Lock()
        self.requests: list[dict] = []
        self.blocked_reqs: list[tuple[str, str]] = []
        self.sibling_marker_hits: list[str] = []
        self.bg_entered = threading.Event()
        self.bg_release = threading.Event()
        self.sib_entered = threading.Event()
        self.sib_release = threading.Event()
        self.fg_followup_seen = threading.Event()
        self.bg_followup_seen = threading.Event()
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def _event(self, kind: str, **fields) -> None:
                self.wfile.write(f"event: {kind}\ndata: {json.dumps({'type': kind, **fields})}\n\n".encode("utf-8"))
                self.wfile.flush()

            def _emit_tool(self, index: int, tool_id: str, name: str, payload: dict) -> None:
                self._event("content_block_start", index=index, content_block=dict(type="tool_use", id=tool_id, name=name, input={}))
                self._event("content_block_delta", index=index, delta=dict(type="input_json_delta", partial_json=json.dumps(payload)))
                self._event("content_block_stop", index=index)

            def _emit_text(self, index: int, text: str) -> None:
                self._event("content_block_start", index=index, content_block=dict(type="text", text=""))
                self._event("content_block_delta", index=index, delta=dict(type="text_delta", text=text))
                self._event("content_block_stop", index=index)

            def do_GET(self):
                with outer.lock:
                    outer.blocked_reqs.append(("GET", self.path))
                self.send_response(500)
                self.send_header("Content-Length", "0")
                self.end_headers()

            def do_CONNECT(self):
                with outer.lock:
                    outer.blocked_reqs.append(("CONNECT", self.path))
                self.send_response(500)
                self.end_headers()

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length) if length else b"{}"
                path = self.path.split("?", 1)[0]
                if path == "/v1/messages/count_tokens":
                    payload = json.dumps({"input_tokens": 10}).encode("utf-8")
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(payload)))
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.wfile.write(payload)
                    return
                if path != "/v1/messages":
                    with outer.lock:
                        outer.blocked_reqs.append(("POST", self.path))
                    self.send_response(500)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return

                body = json.loads(raw)
                msgs = body.get("messages", [])
                msgs_json = json.dumps(msgs)
                last_user = next((json.dumps(m.get("content", "")) for m in reversed(msgs) if m.get("role") == "user"), "")
                role = "parent"
                if "cu-fg-work" in msgs_json and "cu-spawn-fg" not in msgs_json:
                    role = "fg"
                elif "cu-bg-work" in msgs_json and "cu-spawn-bg-sib" not in msgs_json:
                    role = "bg"
                elif "cu-sib-work" in msgs_json and "cu-spawn-bg-sib" not in msgs_json:
                    role = "sib"

                found_markers = MARKER_RE.findall(msgs_json)
                with outer.lock:
                    req_idx = len(outer.requests) + 1
                    outer.requests.append({"idx": req_idx, "role": role, "msgs_json": msgs_json, "markers": found_markers})
                    if role == "sib" and found_markers:
                        outer.sibling_marker_hits.extend(found_markers)

                try:
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Cache-Control", "no-cache")
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self._event("message_start", message=dict(id=f"msg_cu_sm_{req_idx}", type="message", role="assistant",
                                                              model=body.get("model", "claude-test"), content=[], usage=dict(input_tokens=10, output_tokens=0)))
                    if role == "parent" and "cu-spawn-fg" in last_user and "tool_result" not in last_user:
                        self._emit_tool(0, "toolu_cu_fg", "Agent", dict(description="cu-fg-worker", prompt="cu-fg-work", subagent_type="general-purpose", run_in_background=False))
                        stop_reason = "tool_use"
                    elif role == "parent" and "cu-spawn-bg-sib" in last_user and "tool_result" not in last_user:
                        self._emit_tool(0, "toolu_cu_bg", "Agent", dict(description="cu-bg-worker", prompt="cu-bg-work", subagent_type="general-purpose", run_in_background=True))
                        self._emit_tool(1, "toolu_cu_sib", "Agent", dict(description="cu-sib-worker", prompt="cu-sib-work", subagent_type="general-purpose", run_in_background=True))
                        stop_reason = "tool_use"
                    elif role == "fg":
                        if found_markers:
                            outer.fg_followup_seen.set()
                        self._emit_text(0, "CU_FG_FOLLOWUP_ACK" if found_markers else "CU_FG_INITIAL_DONE")
                        stop_reason = "end_turn"
                    elif role == "bg":
                        if found_markers:
                            outer.bg_followup_seen.set()
                            reply = "CU_BG_FOLLOWUP_ACK"
                        else:
                            outer.bg_entered.set()
                            if not outer.bg_release.wait(timeout=20.0):
                                return
                            reply = "CU_BG_INITIAL_DONE"
                        self._emit_text(0, reply)
                        stop_reason = "end_turn"
                    elif role == "sib":
                        outer.sib_entered.set()
                        if not outer.sib_release.wait(timeout=20.0):
                            return
                        self._emit_text(0, "CU_SIB_INITIAL_DONE")
                        stop_reason = "end_turn"
                    else:
                        reply = "CU_FRESH_OK" if "cu-fresh-turn" in last_user else "CU_SIB_SESSION_OK" if "cu-sib-session-turn" in last_user else "CU_PARENT_OK"
                        self._emit_text(0, reply)
                        stop_reason = "end_turn"
                    self._event("message_delta", delta=dict(stop_reason=stop_reason, stop_sequence=None), usage=dict(output_tokens=2))
                    self._event("message_stop")
                except (BrokenPipeError, ConnectionResetError, OSError):
                    pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    @property
    def base_url(self) -> str:
        return f"http://127.0.0.1:{self.server.server_port}"

    def reset_child_events(self) -> None:
        for ev in (self.bg_entered, self.bg_release, self.sib_entered, self.sib_release, self.fg_followup_seen, self.bg_followup_seen):
            ev.clear()

    def snapshot_len(self) -> int:
        with self.lock:
            return len(self.requests)

    def since(self, idx: int) -> list[dict]:
        with self.lock:
            return list(self.requests[idx:])

    def marker_roles(self, marker: str, *, since_idx: int = 0) -> list[str]:
        with self.lock:
            return [r["role"] for r in self.requests[since_idx:] if marker in r["msgs_json"]]

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self.bg_release.set()
        self.sib_release.set()
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=3)


def _ps_field(pid: int, field: str) -> str:
    res = subprocess.run(["ps", "-p", str(pid), "-o", f"{field}="], capture_output=True, text=True, timeout=5)
    return res.stdout.strip() if res.returncode == 0 else ""


def ps_info(pid: int, *, include_identity: bool = False) -> dict | None:
    res = subprocess.run(["ps", "-p", str(pid), "-o", "pid=,ppid=,pgid=,stat=,comm="], capture_output=True, text=True, timeout=5)
    out = res.stdout.strip()
    if res.returncode != 0 or not out or len(parts := out.split(None, 4)) < 5:
        return None
    info = {"pid": int(parts[0]), "ppid": int(parts[1]), "pgid": int(parts[2]), "stat": parts[3], "comm": parts[4].strip()}
    if include_identity:
        info["lstart"], info["args"] = _ps_field(pid, "lstart"), _ps_field(pid, "args")
    return info


def descendants_of(root_pid: int, *, include_identity: bool = False) -> list[dict]:
    res = subprocess.run(["ps", "-axo", "pid=,ppid=,pgid=,stat=,comm="], capture_output=True, text=True, timeout=5)
    by_ppid: dict[int, list[dict]] = {}
    for line in res.stdout.splitlines() if res.returncode == 0 else ():
        if len(parts := line.split(None, 4)) < 5:
            continue
        try:
            row = {"pid": int(parts[0]), "ppid": int(parts[1]), "pgid": int(parts[2]), "stat": parts[3], "comm": parts[4].strip()}
        except ValueError:
            continue
        by_ppid.setdefault(row["ppid"], []).append(row)
    found, q, seen = [], list(by_ppid.get(root_pid, [])), {root_pid}
    while q:
        cur = q.pop(0)
        if cur["pid"] in seen:
            continue
        seen.add(cur["pid"])
        found.append((ps_info(cur["pid"], include_identity=True) if include_identity else None) or cur)
        q.extend(by_ppid.get(cur["pid"], []))
    return found


def is_gone(pid: int) -> bool:
    try:
        os.kill(pid, 0)
        return False
    except ProcessLookupError:
        return ps_info(pid) is None
    except PermissionError:
        return False


def pgid_alive(pgid: int) -> bool:
    try:
        os.killpg(pgid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


def reap_owned_pid(expected: dict, root_pgid: int) -> None:
    pid = expected["pid"]
    for sig in (signal.SIGTERM, signal.SIGKILL):
        cur = ps_info(pid, include_identity=True)
        if cur is None:
            return
        if cur["pgid"] != root_pgid or (expected.get("lstart") and cur.get("lstart") != expected["lstart"]) or cur["comm"] != expected["comm"] or cur.get("args") != expected.get("args"):
            raise RuntimeError(f"refusing to signal non-owned process {cur}")
        try:
            os.kill(pid, sig)
        except ProcessLookupError:
            return
        end = time.monotonic() + (1.5 if sig == signal.SIGTERM else 1.0)
        while time.monotonic() < end:
            if is_gone(pid):
                return
            time.sleep(0.05)


def cleanup_process_tree(proc: subprocess.Popen, tracked: list[dict]) -> None:
    extra = descendants_of(proc.pid, include_identity=True)
    if proc.poll() is None:
        try:
            os.killpg(proc.pid, signal.SIGTERM)
            proc.wait(timeout=3)
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.wait(timeout=3)
        except ProcessLookupError:
            pass
    seen: set[int] = set()
    for p in tracked + extra:
        if p["pid"] not in seen:
            seen.add(p["pid"])
            reap_owned_pid(p, proc.pid)
    assert not pgid_alive(proc.pid), f"owned pgid {proc.pid} still alive after cleanup"


_probe_cid = 120_000


class InspectorProbe:
    """Minimal RFC 6455 Unix-socket CDP client used only on the owned disposable runtime."""

    def __init__(self, sock_path: Path):
        global _probe_cid
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(6.0)
        self.sock.connect(str(sock_path))
        key = base64.b64encode(os.urandom(16)).decode()
        self.sock.sendall((
            "GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        ).encode())
        buf = b""
        while b"\r\n\r\n" not in buf:
            if not (chunk := self.sock.recv(4096)):
                raise EOFError("inspector handshake closed")
            buf += chunk
        self._buf = bytearray(buf.split(b"\r\n\r\n", 1)[1])
        _probe_cid = (_probe_cid + 100_000) % 1_900_000_000
        self.cid = _probe_cid

    def _send(self, text: str) -> None:
        payload, mask = text.encode(), os.urandom(4)
        n = len(payload)
        header = bytearray([0x81, 0x80 | n]) if n < 126 else bytearray([0x81, 0xFE, *struct.pack("!H", n)]) if n < 65536 else bytearray([0x81, 0xFF, *struct.pack("!Q", n)])
        self.sock.sendall(bytes(header) + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(payload)))

    def _recv_exact(self, n: int) -> bytes:
        while len(self._buf) < n:
            if not (chunk := self.sock.recv(max(4096, n - len(self._buf)))):
                raise EOFError("inspector disconnected")
            self._buf.extend(chunk)
        out = bytes(self._buf[:n])
        del self._buf[:n]
        return out

    def _recv_text(self) -> str:
        while True:
            b1, b2 = self._recv_exact(2)
            op, length = b1 & 0x0F, b2 & 0x7F
            if length == 126:
                length = struct.unpack("!H", self._recv_exact(2))[0]
            elif length == 127:
                length = struct.unpack("!Q", self._recv_exact(8))[0]
            payload = self._recv_exact(length)
            if op == 1:
                return payload.decode()
            if op == 8:
                raise EOFError("inspector closed")

    def call(self, method: str, params: dict | None = None) -> dict:
        self.cid = (self.cid + 100_000) % 2_000_000_000
        self._send(json.dumps({"id": self.cid, "method": method, "params": params or {}}))
        for _ in range(64):
            msg = json.loads(self._recv_text())
            if msg.get("id") == self.cid:
                if "error" in msg or msg.get("result", {}).get("wasThrown"):
                    raise RuntimeError(f"inspector rejected {method}: {msg}")
                return msg["result"]
        raise RuntimeError(f"inspector response missing for {method}")

    def _bound_this(self, obj_id: str) -> str:
        props = self.call("Runtime.getProperties", {"objectId": obj_id, "ownProperties": True})
        return next(p["value"]["objectId"] for p in props.get("internalProperties", []) if p.get("name") == "boundThis")

    def eval_on_renderer(self, fn: str, arg=None):
        listener = self.call("Runtime.evaluate", {"expression": "process.stdin.listeners('readable').find(f=>f.name==='handleReadable')"})
        terminal = self._bound_this(listener["result"]["objectId"])
        on_input = self.call("Runtime.callFunctionOn", {"objectId": terminal, "functionDeclaration": "function(){return this.host.onInput}"})
        renderer = self._bound_this(on_input["result"]["objectId"])
        params = {"objectId": renderer, "functionDeclaration": fn, "returnByValue": True}
        if arg is not None:
            params["arguments"] = [{"value": arg}]
        return self.call("Runtime.callFunctionOn", params)["result"].get("value")

    def eval_async(self, expr: str):
        r = self.call("Runtime.evaluate", {"expression": expr, "returnByValue": False})["result"]
        if "value" in r or not (obj_id := r.get("objectId")):
            return r.get("value", r)
        if r.get("subtype") == "promise" or r.get("className") == "Promise":
            return self.call("Runtime.awaitPromise", {"promiseObjectId": obj_id, "returnByValue": True})["result"].get("value")
        return self.call("Runtime.callFunctionOn", {"objectId": obj_id, "functionDeclaration": "function(){return this}", "returnByValue": True})["result"].get("value")

    def close(self) -> None:
        try:
            self.sock.sendall(bytes([0x88, 0x80]) + os.urandom(4))
        except OSError:
            pass
        self.sock.close()


WRAP_SUBSCRIBE = """function(req) {
    const stack = [this.container.current], targets = {};
    let steps = 0;
    while (stack.length && ++steps <= 10000) {
        const node = stack.pop();
        if (!node) continue;
        stack.push(node.sibling);
        const p = node.memoizedProps;
        if (p && typeof p === "object") {
            if (p.turn?.getSnapshot && "promptMounted" in p) targets.turn = p.turn;
            if (p.messageQueue?.getCommandQueueSnapshot) targets.queue = p.messageQueue;
            if ("session" in p && "messageQueue" in p && typeof p.store?.getState === "function") targets.subagents = p.store;
        }
        stack.push(node.child);
    }
    const kinds = req.kind === "all" ? ["turn", "queue", "subagents"] : [req.kind];
    for (const k of kinds) if (!targets[k]) return {error: "missing target " + k};
    if (req.action === "install") {
        for (const k of kinds) {
            const t = targets[k], key = "__harnctlCuSmSub_" + k;
            if (!t[key]) {
                const orig = t.subscribe, stats = {subscribes: 0, unsubscribes: 0, active: 0, orig};
                t.subscribe = function(fn) {
                    stats.subscribes += 1; stats.active += 1;
                    const unsub = orig.call(this, fn); let done = false;
                    return function() { if (!done) { done = true; stats.unsubscribes += 1; stats.active -= 1; } return unsub(); };
                };
                t[key] = stats;
            }
        }
        return {installed: true};
    }
    if (req.action === "read") {
        const out = {};
        for (const k of kinds) { const s = targets[k]["__harnctlCuSmSub_" + k]; out[k] = {subscribes: s.subscribes, unsubscribes: s.unsubscribes, active: s.active}; }
        return out;
    }
    if (req.action === "restore") {
        for (const k of kinds) { const t = targets[k], s = t["__harnctlCuSmSub_" + k]; if (s) { t.subscribe = s.orig; delete t["__harnctlCuSmSub_" + k]; } }
        return {restored: true};
    }
    return {error: "unknown action"};
}"""

READ_TUI_STATE = """function() {
    const stack = [this.container.current];
    let turn = null, store = null, steps = 0;
    while (stack.length && ++steps <= 10000) {
        const node = stack.pop();
        if (!node) continue;
        stack.push(node.sibling);
        const p = node.memoizedProps;
        if (p && typeof p === "object") {
            if (p.turn?.buildToolUseContext && !turn) turn = p.turn;
            if (p.store?.getState && !store) store = p.store;
        }
        stack.push(node.child);
    }
    const s = store?.getState(), tasks = {};
    for (const [k, v] of Object.entries(s?.tasks || {})) {
        tasks[k] = {id: v.id, agentId: v.agentId, status: v.status, description: v.description,
                    pendingCount: Array.isArray(v.pendingMessages) ? v.pendingMessages.length : 0,
                    pendingTexts: Array.isArray(v.pendingMessages) ? v.pendingMessages.map(m => m.text) : []};
    }
    return {sessionId: turn?._host?.session?.id ?? null,
            mainAgentId: turn?.buildToolUseContext([], new Map(), new AbortController(), "claude-sonnet-4-6")?.agentContext?.agentId ?? null,
            runningSubagents: s?.runningSubagents ?? -1, sendMessagePins: s?.sendMessagePins ?? {}, tasks};
}"""


def probe_renderer(sock: Path, fn: str, arg=None):
    probe = InspectorProbe(sock)
    try:
        return probe.eval_on_renderer(fn, arg)
    finally:
        probe.close()


def probe_gc_state(sock: Path) -> dict:
    probe = InspectorProbe(sock)
    try:
        return probe.eval_async("""(async () => {
            const { Gc } = await import("/$bunfs/root/chunk-yc52gktf.js");
            const b = Gc(), tc = b.toolContext(new AbortController()), st = tc.getAppState(), tasks = {};
            for (const [k, v] of Object.entries(st.tasks || {})) {
                tasks[k] = {id: v.id, agentId: v.agentId, status: v.status, description: v.description,
                            pendingCount: Array.isArray(v.pendingMessages) ? v.pendingMessages.length : 0,
                            pendingTexts: Array.isArray(v.pendingMessages) ? v.pendingMessages.map(m => m.text) : []};
            }
            return {sessionId: tc.session?.id ?? null, mainAgentId: tc.agentContext?.agentId ?? null,
                    runningSubagents: st.runningSubagents ?? -1, sendMessagePins: st.sendMessagePins || [], tasks,
                    messagesJson: JSON.stringify(b.messages())};
        })()""")
    finally:
        probe.close()


def invoke(cwd: Path, env: dict, *args, cmd_prefix: list[str] | None = None, check: bool = True) -> subprocess.CompletedProcess:
    res = subprocess.run([*(cmd_prefix or HARNCTL_RAW), *args], cwd=cwd, env=env, stdin=subprocess.DEVNULL, capture_output=True, timeout=15, text=True)
    if check:
        assert res.returncode == 0, (args, res.returncode, res.stderr, res.stdout)
    return res


def invoke_json(cwd: Path, env: dict, *args, cmd_prefix: list[str] | None = None) -> dict:
    last = None
    for _ in range(5):
        res = invoke(cwd, env, *args, cmd_prefix=cmd_prefix, check=False)
        last = res
        if res.returncode == 0:
            return json.loads(res.stdout)
        if "Resource temporarily unavailable" not in res.stderr:
            break
        time.sleep(0.1)
    raise AssertionError((args, last.returncode if last else None, last.stderr if last else None, last.stdout if last else None))


def read_trace_lines(trace_file: Path) -> list[str]:
    return [line for line in trace_file.read_text(encoding="utf-8").splitlines() if line.strip()]


def assert_new_receipt(trace_file: Path, prev_count: int, binding: str, forbidden_marker: str | None = None) -> dict:
    added = [json.loads(line) for line in read_trace_lines(trace_file)[prev_count:]]
    assert len(added) == 1, f"expected 1 receipt for {binding}, got {added}"
    rec = added[0]
    assert rec.get("harness") == "claude" and rec.get("namespace") == "runtime" and rec.get("binding") == binding, rec
    assert rec.get("implementation") == "inspector" and rec.get("outcome") in ("dispatched", "confirmed"), rec
    if forbidden_marker:
        assert forbidden_marker not in json.dumps(rec), f"raw marker leaked into trace: {rec}"
    return rec


def send_child_cmd(cwd: Path, env: dict, *, sock: Path, session_id: str, agent_id: str, text: str, instance_id: str | None = None, trace_file: Path | None = None) -> subprocess.CompletedProcess:
    args = ["runtime", "subagent", "send-message", "--socket", str(sock), "--session", session_id, "--agent", agent_id, "--text", text]
    if instance_id is not None:
        args.extend(["--instance", instance_id])
    return invoke(cwd, env, *args, cmd_prefix=harnctl_with_trace(trace_file) if trace_file else HARNCTL_RAW, check=False)


def assert_send_accepted(res: subprocess.CompletedProcess, agent_id: str, marker: str) -> dict:
    assert res.returncode == 0, (res.returncode, res.stderr, res.stdout)
    assert marker not in res.stdout and marker not in res.stderr, (marker, res.stdout, res.stderr)
    doc = json.loads(res.stdout)
    assert doc["meta"]["harness"] == "claude" and doc["meta"]["namespace"] == "runtime" and doc["meta"]["binding"] == "subagent.send-message", doc
    assert doc["meta"]["outcome"] in ("dispatched", "confirmed"), doc
    assert doc["result"].get("accepted") is True and doc["result"].get("agent_id") == agent_id and "delivered" not in doc["result"], doc
    return doc


def assert_send_rejected(res: subprocess.CompletedProcess, marker: str) -> None:
    assert res.returncode != 0 and res.stdout == "", (res.returncode, res.stdout, res.stderr)
    if marker:
        assert marker not in res.stderr, f"raw marker leaked to stderr: {res.stderr!r}"


@contextmanager
def managed_tui(project: Path, env: dict, sock: Path | None = None, extra_args: tuple[str, ...] = ()):
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
    args = [*HARNCTL_RAW, "cli", "launch", *(("--inspect-socket", str(sock)) if sock is not None else ()), "--", "--permission-mode", "acceptEdits", *extra_args]
    proc = subprocess.Popen(args, cwd=project, env=env, stdin=slave, stdout=slave, stderr=slave, preexec_fn=lambda: (os.setsid(), fcntl.ioctl(slave, termios.TIOCSCTTY, 0)))
    os.close(slave)
    output, output_lock, stop_drain, tracked, master_open = bytearray(), threading.Lock(), threading.Event(), [], True

    def drain_loop() -> None:
        while not stop_drain.is_set():
            try:
                if not select.select([master], [], [], 0.05)[0]:
                    continue
                if not (chunk := os.read(master, 8192)):
                    break
            except OSError as exc:
                if exc.errno in (errno.EIO, errno.EBADF):
                    break
                raise
            if b"\x1b[6n" in chunk:
                try:
                    os.write(master, b"\x1b[1;1R")
                except OSError:
                    pass
            with output_lock:
                output.extend(chunk)
                if len(output) > 131072:
                    del output[:-65536]

    drainer = threading.Thread(target=drain_loop, daemon=True)
    drainer.start()
    try:
        deadline = time.monotonic() + READY_TIMEOUT_S
        prompt_marker = "❯".encode("utf-8")
        while time.monotonic() < deadline:
            assert proc.poll() is None, f"claude exited early: {proc.returncode}"
            with output_lock:
                has_prompt = prompt_marker in output
            if has_prompt and (sock is None or (sock.exists() and invoke(project, env, "runtime", "inspect", "draft", "--socket", str(sock), check=False).returncode == 0)):
                break
            time.sleep(0.05)
        else:
            raise TimeoutError(f"TUI target did not become ready (sock={sock})")
        tracked = descendants_of(proc.pid, include_identity=True)
        instance_id = None
        if sock is not None:
            disc = invoke_json(project, env, "registry", "session", "discover", "--project", str(project), "--socket", str(sock))
            instance_id = next(s["id"] for s in disc["result"]["sessions"] if s["pid"] == proc.pid)

        def close_master() -> None:
            nonlocal master_open
            if master_open:
                stop_drain.set()
                drainer.join(timeout=2)
                os.close(master)
                master_open = False

        yield proc, master, instance_id, close_master
    finally:
        stop_drain.set()
        drainer.join(timeout=2)
        if master_open:
            os.close(master)
        cleanup_process_tree(proc, tracked)


@contextmanager
def managed_stream_json(project: Path, env: dict, sock: Path):
    proc = subprocess.Popen(
        [*HARNCTL_RAW, "cli", "launch", "--inspect-socket", str(sock), "--",
         "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--tools", "Agent,SendMessage", "--allowedTools", "Agent"],
        cwd=project, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, start_new_session=True,
    )
    q: queue.Queue = queue.Queue()
    events: list[dict] = []

    def _reader() -> None:
        assert proc.stdout is not None
        for line in proc.stdout:
            if line := line.strip():
                try:
                    q.put(json.loads(line))
                except ValueError:
                    q.put({"raw": line})
        q.put(None)

    threading.Thread(target=_reader, daemon=True).start()
    tracked: list[dict] = []
    try:
        deadline = time.monotonic() + READY_TIMEOUT_S
        while time.monotonic() < deadline:
            assert proc.poll() is None, f"headless exited early: {proc.returncode}"
            if sock.exists():
                try:
                    InspectorProbe(sock).close()
                    break
                except (OSError, EOFError, RuntimeError):
                    pass
            time.sleep(0.05)
        else:
            raise TimeoutError("headless stream-json inspector socket did not become ready")
        tracked = descendants_of(proc.pid, include_identity=True)

        def send_msg(obj: dict) -> None:
            assert proc.stdin is not None
            proc.stdin.write(json.dumps(obj) + "\n")
            proc.stdin.flush()

        def wait_ev(pred, *, since: int = 0, timeout: float = 15.0) -> dict:
            for idx in range(since, len(events)):
                if pred(events[idx]):
                    return events[idx]
            end = time.monotonic() + timeout
            while time.monotonic() < end:
                try:
                    ev = q.get(timeout=max(0.05, end - time.monotonic()))
                except queue.Empty:
                    continue
                if ev is None:
                    raise EOFError("stream-json stdout closed unexpectedly")
                events.append(ev)
                if pred(ev):
                    return ev
            raise TimeoutError(f"timed out waiting for stream-json event; recent={events[-6:]}")

        send_msg({"type": "control_request", "request_id": "cu_init", "request": {"subtype": "initialize"}})
        wait_ev(lambda e: e.get("type") == "control_response" and e.get("response", {}).get("request_id") == "cu_init")
        yield proc, send_msg, wait_ev, events
    finally:
        try:
            if proc.stdin and not proc.stdin.closed:
                proc.stdin.close()
        except OSError:
            pass
        cleanup_process_tree(proc, tracked)


def wait_tui_idle(project: Path, env: dict, sock: Path, pred=None, timeout: float = 12.0) -> dict:
    deadline, last = time.monotonic() + timeout, None
    while time.monotonic() < deadline:
        st_turn = invoke_json(project, env, "runtime", "inspect", "turn.status", "--socket", str(sock))["result"]
        st_ui = probe_renderer(sock, READ_TUI_STATE)
        last = (st_turn, st_ui)
        if not st_turn["query_active"] and not st_turn["loading"] and (pred is None or pred(st_ui)):
            return st_ui
        time.sleep(0.08)
    raise AssertionError(f"TUI did not settle: last={last}")


def verify_leftover_socket_unchanged(project: Path, env: dict, sock: Path) -> None:
    fake_sid, fake_aid = "11111111-2222-4333-8444-555555555555", "a1234567890abcdef"
    if sock.exists() or sock.is_symlink():
        st = sock.lstat()
        assert stat.S_ISSOCK(st.st_mode) and st.st_uid == os.geteuid(), st
        before = (st.st_ino, st.st_mode, st.st_mtime_ns)
        assert_send_rejected(send_child_cmd(project, env, sock=sock, session_id=fake_sid, agent_id=fake_aid, text="CU_MSG_DEAD"), "CU_MSG_DEAD")
        st_after = sock.lstat()
        assert (st_after.st_ino, st_after.st_mode, st_after.st_mtime_ns) == before, "post-exit call mutated leftover socket"
    else:
        assert_send_rejected(send_child_cmd(project, env, sock=sock, session_id=fake_sid, agent_id=fake_aid, text="CU_MSG_DEAD"), "CU_MSG_DEAD")


def verify_preexisting_stale_and_abrupt_client(root: Path, project: Path, env: dict, srv: SubagentSendCleanupServer) -> None:
    req_before = srv.snapshot_len()
    fake_sid, fake_aid = "11111111-2222-4333-8444-555555555555", "a1234567890abcdef"
    missing_sock = root / "missing.sock"
    assert_send_rejected(send_child_cmd(project, env, sock=missing_sock, session_id=fake_sid, agent_id=fake_aid, text="CU_MSG_MISSING"), "CU_MSG_MISSING")
    assert not missing_sock.exists()

    stale_sock = root / "stale-preexisting.sock"
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.bind(str(stale_sock))
    s.close()
    st_stale = stale_sock.lstat()
    stale_meta = (st_stale.st_ino, st_stale.st_mode, st_stale.st_mtime_ns)
    launch_reuse = invoke(project, env, "cli", "launch", "--inspect-socket", str(stale_sock), check=False)
    assert launch_reuse.returncode != 0 and "unused" in launch_reuse.stderr, launch_reuse.stderr
    assert_send_rejected(send_child_cmd(project, env, sock=stale_sock, session_id=fake_sid, agent_id=fake_aid, text="CU_MSG_STALE"), "CU_MSG_STALE")
    st_after = stale_sock.lstat()
    assert (st_after.st_ino, st_after.st_mode, st_after.st_mtime_ns) == stale_meta

    reg_sock = root / "regular-preexisting.sock"
    reg_sock.write_bytes(b"keep-bytes")
    assert invoke(project, env, "cli", "launch", "--inspect-socket", str(reg_sock), check=False).returncode != 0
    assert_send_rejected(send_child_cmd(project, env, sock=reg_sock, session_id=fake_sid, agent_id=fake_aid, text="CU_MSG_REG"), "CU_MSG_REG")
    assert reg_sock.read_bytes() == b"keep-bytes"

    stalled_sock, doomed_trace = root / "stalled.sock", root / "doomed-send.trace"
    doomed_trace.write_text("", encoding="utf-8")
    srv_sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    srv_sock.settimeout(5.0)
    srv_sock.bind(str(stalled_sock))
    srv_sock.listen(8)
    children: list[subprocess.Popen] = []
    try:
        for sig in (signal.SIGTERM, signal.SIGKILL, signal.SIGINT):
            secret = f"CU_MSG_ABORT_{sig.value}"
            proc = subprocess.Popen(
                [*harnctl_with_trace(doomed_trace), "runtime", "subagent", "send-message", "--socket", str(stalled_sock),
                 "--session", fake_sid, "--agent", fake_aid, "--text", secret],
                cwd=project, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
            )
            children.append(proc)
            conn, _ = srv_sock.accept()
            try:
                proc.send_signal(sig)
                assert proc.wait(timeout=3) == -sig
                assert (proc.stdout.read() if proc.stdout else "") == "" and secret not in (proc.stderr.read() if proc.stderr else "")
                assert doomed_trace.read_text(encoding="utf-8") == "" and is_gone(proc.pid) and not descendants_of(proc.pid)
            finally:
                conn.close()
    finally:
        for c in children:
            if c.poll() is None:
                c.kill()
                c.wait(timeout=3)
        srv_sock.close()
        for p in (stale_sock, reg_sock, stalled_sock):
            p.unlink(missing_ok=True)
    assert srv.snapshot_len() == req_before


def check_tui_mode(root: Path, project: Path, config: Path, env: dict, srv: SubagentSendCleanupServer, trace_file: Path) -> tuple[str, str]:
    srv.reset_child_events()
    sock_a, sock_s = root / "tui-a.sock", root / "tui-sib.sock"
    with (
        managed_tui(project, env, sock=sock_a, extra_args=("--tools", "Agent,SendMessage")) as (proc_a, master_a, inst_a, _),
        managed_tui(project, env, sock=sock_s, extra_args=("--tools", "Agent,SendMessage")) as (proc_s, master_s, inst_s, _),
    ):
        probe_renderer(sock_a, WRAP_SUBSCRIBE, {"kind": "all", "action": "install"})
        try:
            invoke_json(project, env, "runtime", "send", "--socket", str(sock_a), "--instance", inst_a, "--text", "cu-spawn-fg")
            st_fg = wait_tui_idle(project, env, sock_a, pred=lambda s: any(t["description"] == "cu-fg-worker" and t["status"] == "completed" for t in s["tasks"].values()))
            fg_id = next(t["agentId"] for t in st_fg["tasks"].values() if t["description"] == "cu-fg-worker")

            invoke_json(project, env, "runtime", "send", "--socket", str(sock_a), "--instance", inst_a, "--text", "cu-spawn-bg-sib")
            assert srv.bg_entered.wait(timeout=12.0) and srv.sib_entered.wait(timeout=12.0)
            st_bg = wait_tui_idle(project, env, sock_a, pred=lambda s: s["runningSubagents"] == 2)
            bg_id = next(t["agentId"] for t in st_bg["tasks"].values() if t["description"] == "cu-bg-worker")
            sib_id = next(t["agentId"] for t in st_bg["tasks"].values() if t["description"] == "cu-sib-worker")
            sid_a, main_aid_a = st_bg["sessionId"], st_bg["mainAgentId"]
            sid_s = probe_renderer(sock_s, READ_TUI_STATE)["sessionId"]
            assert sid_a and main_aid_a and sid_s and sid_s != sid_a

            req_neg = srv.snapshot_len()
            pins_before = st_bg["sendMessagePins"]
            sub_before_neg = probe_renderer(sock_a, WRAP_SUBSCRIBE, {"kind": "all", "action": "read"})
            for n_sock, n_sid, n_agent, n_inst, n_text in (
                (sock_a, sid_a, "nonexistent_agent_999", inst_a, "CU_MSG_NEG_BAD_FMT"),
                (sock_a, sid_a, "a1111111111111111", inst_a, "CU_MSG_NEG_UNKNOWN_HEX"),
                (sock_a, sid_a, sid_a, inst_a, "CU_MSG_NEG_PARENT_SID"),
                (sock_a, sid_a, main_aid_a, inst_a, "CU_MSG_NEG_PARENT_AID"),
                (sock_a, sid_a, "main", inst_a, "CU_MSG_NEG_MAIN"),
                (sock_a, sid_a, "default", inst_a, "CU_MSG_NEG_DEFAULT"),
                (sock_a, sid_s, fg_id, inst_a, "CU_MSG_NEG_WRONG_SID"),
                (sock_s, sid_a, fg_id, inst_s, "CU_MSG_NEG_WRONG_SOCK"),
                (sock_a, sid_a, fg_id, inst_s, "CU_MSG_NEG_WRONG_INST"),
                (sock_a, sid_a, "*", inst_a, "CU_MSG_NEG_STAR"),
                (sock_a, sid_a, fg_id, inst_a, ""),
                (sock_a, sid_a, fg_id, inst_a, "   \n\t "),
            ):
                assert_send_rejected(send_child_cmd(project, env, sock=n_sock, session_id=n_sid, agent_id=n_agent, text=n_text, instance_id=n_inst), n_text)
            assert srv.snapshot_len() == req_neg
            st_after_neg = probe_renderer(sock_a, READ_TUI_STATE)
            assert st_after_neg["sendMessagePins"] == pins_before and st_after_neg["tasks"][sib_id]["pendingCount"] == 0
            assert probe_renderer(sock_a, WRAP_SUBSCRIBE, {"kind": "all", "action": "read"}) == sub_before_neg

            fg_marker = "CU_MSG_TUI_FG_101"
            req_fg0, trace_n0 = srv.snapshot_len(), len(read_trace_lines(trace_file))
            assert_send_accepted(send_child_cmd(project, env, sock=sock_a, session_id=sid_a, agent_id=fg_id, text=fg_marker, instance_id=inst_a, trace_file=trace_file), fg_id, fg_marker)
            assert_new_receipt(trace_file, trace_n0, "subagent.send-message", forbidden_marker=fg_marker)
            assert srv.fg_followup_seen.wait(timeout=12.0)
            deadline = time.monotonic() + 12.0
            while time.monotonic() < deadline and not any(r["role"] == "parent" and "CU_FG_FOLLOWUP_ACK" in r["msgs_json"] for r in srv.since(req_fg0)):
                time.sleep(0.05)
            st_after_fg = wait_tui_idle(project, env, sock_a, pred=lambda s: s["tasks"][fg_id]["status"] == "completed" and s["runningSubagents"] == 2)
            assert srv.marker_roles(fg_marker, since_idx=req_fg0) == ["fg"] and fg_id in json.dumps(st_after_fg["sendMessagePins"])

            bg_marker = "CU_MSG_TUI_BG_202"
            req_bg0, trace_n1 = srv.snapshot_len(), len(read_trace_lines(trace_file))
            sub_before_bg = probe_renderer(sock_a, WRAP_SUBSCRIBE, {"kind": "all", "action": "read"})
            assert_send_accepted(send_child_cmd(project, env, sock=sock_a, session_id=sid_a, agent_id=bg_id, text=bg_marker, instance_id=inst_a, trace_file=trace_file), bg_id, bg_marker)
            assert_new_receipt(trace_file, trace_n1, "subagent.send-message", forbidden_marker=bg_marker)
            time.sleep(0.3)
            assert srv.marker_roles(bg_marker, since_idx=req_bg0) == [] and proc_a.poll() is None

            st_held = probe_renderer(sock_a, READ_TUI_STATE)
            assert st_held["tasks"][bg_id]["pendingTexts"] == [bg_marker] and st_held["tasks"][sib_id]["pendingCount"] == 0
            assert probe_renderer(sock_a, WRAP_SUBSCRIBE, {"kind": "all", "action": "read"}) == sub_before_bg

            srv.bg_release.set()
            assert srv.bg_followup_seen.wait(timeout=15.0)
            deadline = time.monotonic() + 12.0
            while time.monotonic() < deadline and not any(r["role"] == "parent" and "CU_BG_FOLLOWUP_ACK" in r["msgs_json"] for r in srv.since(req_bg0)):
                time.sleep(0.05)
            wait_tui_idle(project, env, sock_a, pred=lambda s: s["runningSubagents"] == 1)
            assert srv.marker_roles(bg_marker, since_idx=req_bg0) == ["bg"]

            req_s = srv.snapshot_len()
            invoke_json(project, env, "runtime", "send", "--socket", str(sock_s), "--instance", inst_s, "--text", "cu-sib-session-turn")
            wait_tui_idle(project, env, sock_s)
            assert not any(fg_marker in r["msgs_json"] or bg_marker in r["msgs_json"] for r in srv.since(req_s))
            assert not probe_renderer(sock_s, READ_TUI_STATE)["sendMessagePins"]

            srv.sib_release.set()
            wait_tui_idle(project, env, sock_a, pred=lambda s: s["runningSubagents"] == 0)
            assert srv.sibling_marker_hits == []

            parent_text = next(config.rglob(f"{sid_a}.jsonl")).read_text(encoding="utf-8")
            assert fg_marker not in parent_text and bg_marker not in parent_text
            assert "CU_FG_FOLLOWUP_ACK" in parent_text and "CU_BG_FOLLOWUP_ACK" in parent_text
            for line in parent_text.splitlines():
                if line.strip() and (row := json.loads(line)).get("type") == "user" and row.get("origin", {}).get("kind") == "human":
                    assert fg_marker not in json.dumps(row) and bg_marker not in json.dumps(row)

            fg_tx = next(config.rglob(f"agent-{fg_id}.jsonl")).read_text(encoding="utf-8")
            bg_tx = next(config.rglob(f"agent-{bg_id}.jsonl")).read_text(encoding="utf-8")
            sib_tx = next(config.rglob(f"agent-{sib_id}.jsonl")).read_text(encoding="utf-8")
            assert fg_marker in fg_tx and "CU_FG_FOLLOWUP_ACK" in fg_tx and bg_marker in bg_tx and "CU_BG_FOLLOWUP_ACK" in bg_tx
            assert fg_marker not in sib_tx and bg_marker not in sib_tx
        finally:
            srv.bg_release.set()
            srv.sib_release.set()
            if proc_a.poll() is None:
                try:
                    probe_renderer(sock_a, WRAP_SUBSCRIBE, {"kind": "all", "action": "restore"})
                except (OSError, EOFError, RuntimeError):
                    pass
                os.write(master_a, b"/exit\r")
                proc_a.wait(timeout=8)
            if proc_s.poll() is None:
                os.write(master_s, b"/exit\r")
                proc_s.wait(timeout=8)

    assert is_gone(proc_a.pid) and not descendants_of(proc_a.pid) and not pgid_alive(proc_a.pid)
    assert is_gone(proc_s.pid) and not descendants_of(proc_s.pid) and not pgid_alive(proc_s.pid)
    verify_leftover_socket_unchanged(project, env, sock_a)
    verify_leftover_socket_unchanged(project, env, sock_s)
    return sid_a, fg_id


def check_headless_stream_json_mode(root: Path, project: Path, env: dict, srv: SubagentSendCleanupServer, trace_file: Path) -> None:
    srv.reset_child_events()
    sock_h = root / "headless.sock"
    with managed_stream_json(project, env, sock_h) as (proc_h, send_msg, wait_ev, events):
        c0 = len(events)
        send_msg({"type": "user", "message": {"role": "user", "content": "cu-spawn-fg"}})
        fg_start = wait_ev(lambda e: e.get("type") == "system" and e.get("subtype") == "task_started", since=c0)
        fg_id, sid_h = fg_start["task_id"], fg_start["session_id"]
        wait_ev(lambda e: e.get("type") == "result", since=c0)

        c1 = len(events)
        send_msg({"type": "user", "message": {"role": "user", "content": "cu-spawn-bg-sib"}})
        bg_id = wait_ev(lambda e: e.get("type") == "system" and e.get("subtype") == "task_started" and e.get("description") == "cu-bg-worker", since=c1)["task_id"]
        sib_id = wait_ev(lambda e: e.get("type") == "system" and e.get("subtype") == "task_started" and e.get("description") == "cu-sib-worker", since=c1)["task_id"]
        wait_ev(lambda e: e.get("type") == "result", since=c1)
        assert srv.bg_entered.wait(timeout=12.0) and srv.sib_entered.wait(timeout=12.0)

        req_neg = srv.snapshot_len()
        for n_agent, n_text in (
            ("nonexistent_sj_999", "CU_MSG_SJ_BAD_FMT"),
            ("a1111111111111111", "CU_MSG_SJ_UNKNOWN_HEX"),
            (sid_h, "CU_MSG_SJ_SID"),
            ("main", "CU_MSG_SJ_MAIN"),
            ("default", "CU_MSG_SJ_DEFAULT"),
            ("*", "CU_MSG_SJ_STAR"),
            (fg_id, ""),
        ):
            assert_send_rejected(send_child_cmd(project, env, sock=sock_h, session_id=sid_h, agent_id=n_agent, text=n_text), n_text)
        assert srv.snapshot_len() == req_neg

        fg_marker = "CU_MSG_SJ_FG_303"
        c2, req_fg0, trace_n0 = len(events), srv.snapshot_len(), len(read_trace_lines(trace_file))
        assert_send_accepted(send_child_cmd(project, env, sock=sock_h, session_id=sid_h, agent_id=fg_id, text=fg_marker, trace_file=trace_file), fg_id, fg_marker)
        assert_new_receipt(trace_file, trace_n0, "subagent.send-message", forbidden_marker=fg_marker)
        assert srv.fg_followup_seen.wait(timeout=12.0)
        wait_ev(lambda e: e.get("type") == "system" and e.get("subtype") == "task_notification" and e.get("task_id") == fg_id, since=c2)
        wait_ev(lambda e: e.get("type") == "result", since=c2)
        assert srv.marker_roles(fg_marker, since_idx=req_fg0) == ["fg"]

        bg_marker = "CU_MSG_SJ_BG_404"
        c3, req_bg0, trace_n1 = len(events), srv.snapshot_len(), len(read_trace_lines(trace_file))
        assert_send_accepted(send_child_cmd(project, env, sock=sock_h, session_id=sid_h, agent_id=bg_id, text=bg_marker, trace_file=trace_file), bg_id, bg_marker)
        assert_new_receipt(trace_file, trace_n1, "subagent.send-message", forbidden_marker=bg_marker)
        time.sleep(0.3)
        assert srv.marker_roles(bg_marker, since_idx=req_bg0) == [] and proc_h.poll() is None

        gc_state = probe_gc_state(sock_h)
        assert gc_state["tasks"][bg_id]["pendingTexts"] == [bg_marker] and gc_state["tasks"][sib_id]["pendingCount"] == 0

        srv.bg_release.set()
        assert srv.bg_followup_seen.wait(timeout=15.0)
        wait_ev(lambda e: e.get("type") == "system" and e.get("subtype") == "task_notification" and e.get("task_id") == bg_id, since=c3)
        first_bg_idx = next(i for i in range(c3, len(events)) if events[i].get("type") == "system" and events[i].get("subtype") == "task_notification" and events[i].get("task_id") == bg_id)
        wait_ev(lambda e: e.get("type") == "system" and e.get("subtype") == "task_notification" and e.get("task_id") == bg_id, since=first_bg_idx + 1)
        deadline = time.monotonic() + 12.0
        while time.monotonic() < deadline and not any(r["role"] == "parent" and "CU_BG_FOLLOWUP_ACK" in r["msgs_json"] for r in srv.since(req_bg0)):
            time.sleep(0.05)
        wait_ev(lambda e: e.get("type") == "result", since=first_bg_idx + 1)
        assert srv.marker_roles(bg_marker, since_idx=req_bg0) == ["bg"]

        c4, req_sib0 = len(events), srv.snapshot_len()
        send_msg({"type": "control_request", "request_id": "cu_stop_sib", "request": {"subtype": "stop_task", "task_id": sib_id}})
        wait_ev(lambda e: e.get("type") == "control_response" and e.get("response", {}).get("request_id") == "cu_stop_sib", since=c4)
        srv.sib_release.set()
        sib_notif = wait_ev(lambda e: e.get("type") == "system" and e.get("subtype") == "task_notification" and e.get("task_id") == sib_id, since=c4)
        deadline = time.monotonic() + 12.0
        while time.monotonic() < deadline and not any(r["role"] == "parent" and sib_id in r["msgs_json"] for r in srv.since(req_sib0)):
            time.sleep(0.05)
        wait_ev(lambda e: e.get("type") == "result", since=events.index(sib_notif) + 1)
        req_stop = srv.snapshot_len()
        assert_send_rejected(send_child_cmd(project, env, sock=sock_h, session_id=sid_h, agent_id=sib_id, text="CU_MSG_SJ_STOPPED"), "CU_MSG_SJ_STOPPED")
        assert srv.snapshot_len() == req_stop, srv.since(req_stop)

        gc_end = probe_gc_state(sock_h)
        assert fg_marker not in gc_end["messagesJson"] and bg_marker not in gc_end["messagesJson"]
        assert "CU_FG_FOLLOWUP_ACK" in gc_end["messagesJson"] and "CU_BG_FOLLOWUP_ACK" in gc_end["messagesJson"]
        assert proc_h.stdin is not None
        proc_h.stdin.close()
        assert proc_h.wait(timeout=10) == 0

    assert is_gone(proc_h.pid) and not descendants_of(proc_h.pid) and not pgid_alive(proc_h.pid)
    verify_leftover_socket_unchanged(project, env, sock_h)


def check_target_kill_and_fresh_launch(root: Path, project: Path, env: dict, srv: SubagentSendCleanupServer, old_sid: str, old_fg_id: str) -> None:
    srv.reset_child_events()
    sock_k = root / "tui-kill.sock"
    with managed_tui(project, env, sock=sock_k, extra_args=("--tools", "Agent,SendMessage")) as (proc_k, _, inst_k, _):
        invoke_json(project, env, "runtime", "send", "--socket", str(sock_k), "--instance", inst_k, "--text", "cu-spawn-bg-sib")
        assert srv.bg_entered.wait(timeout=12.0)
        st_k = wait_tui_idle(project, env, sock_k, pred=lambda s: s["runningSubagents"] == 2)
        bg_k = next(t["agentId"] for t in st_k["tasks"].values() if t["description"] == "cu-bg-worker")
        assert_send_accepted(send_child_cmd(project, env, sock=sock_k, session_id=st_k["sessionId"], agent_id=bg_k, text="CU_MSG_BEFORE_KILL", instance_id=inst_k), bg_k, "CU_MSG_BEFORE_KILL")
        os.kill(proc_k.pid, signal.SIGKILL)
        assert proc_k.wait(timeout=8) == -signal.SIGKILL

    srv.bg_release.set()
    srv.sib_release.set()
    assert is_gone(proc_k.pid) and not descendants_of(proc_k.pid) and not pgid_alive(proc_k.pid)
    verify_leftover_socket_unchanged(project, env, sock_k)

    sock_f = root / "tui-fresh.sock"
    with managed_tui(project, env, sock=sock_f, extra_args=("--tools", "Agent,SendMessage")) as (proc_f, master_f, inst_f, _):
        st_f = probe_renderer(sock_f, READ_TUI_STATE)
        assert st_f["runningSubagents"] == 0 and st_f["tasks"] == {} and not st_f["sendMessagePins"]
        req_f = srv.snapshot_len()
        assert_send_rejected(send_child_cmd(project, env, sock=sock_f, session_id=old_sid, agent_id=old_fg_id, text="CU_MSG_STALE_SESSION", instance_id=inst_f), "CU_MSG_STALE_SESSION")
        assert srv.snapshot_len() == req_f
        req_ord = srv.snapshot_len()
        invoke_json(project, env, "runtime", "send", "--socket", str(sock_f), "--instance", inst_f, "--text", "cu-fresh-turn")
        wait_tui_idle(project, env, sock_f)
        assert any("cu-fresh-turn" in r["msgs_json"] for r in srv.since(req_ord))
        os.write(master_f, b"/exit\r")
        assert proc_f.wait(timeout=8) == 0
    verify_leftover_socket_unchanged(project, env, sock_f)


def run_check() -> None:
    signal.signal(signal.SIGALRM, lambda *_: (_ for _ in ()).throw(TimeoutError(f"exceeded {SCRIPT_DEADLINE_S}s deadline")))
    signal.alarm(SCRIPT_DEADLINE_S)
    try:
        with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-cu-") as tmp, SubagentSendCleanupServer() as srv:
            os.chmod(tmp, 0o700)
            root = Path(tmp).resolve()
            project, home, config, tmp_dir = root / "project", root / "home", root / "config", root / "tmp"
            for d in (project, home, config, tmp_dir):
                d.mkdir(mode=0o700)
            (config / ".claude.json").write_text(json.dumps({
                "hasCompletedOnboarding": True, "theme": "dark", "lastOnboardingVersion": REVISION,
                "projects": {str(project): {"hasTrustDialogAccepted": True}},
            }), encoding="utf-8")
            trace_file = TRACE_ARG or (root / "trace.jsonl")
            if not trace_file.exists():
                trace_file.touch(mode=0o600)
            env = {
                "PATH": os.environ["PATH"], "HOME": str(home), "XDG_CONFIG_HOME": str(home), "XDG_CACHE_HOME": str(home),
                "TMPDIR": str(tmp_dir), "CLAUDE_CONFIG_DIR": str(config), "ANTHROPIC_AUTH_TOKEN": "local-test",
                "ANTHROPIC_BASE_URL": srv.base_url, "DISABLE_AUTOUPDATER": "1",
                "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1", "TERM": "xterm-256color",
            }
            verify_preexisting_stale_and_abrupt_client(root, project, env, srv)
            old_sid, old_fg_id = check_tui_mode(root, project, config, env, srv, trace_file)
            check_headless_stream_json_mode(root, project, env, srv, trace_file)
            check_target_kill_and_fresh_launch(root, project, env, srv, old_sid, old_fg_id)
            assert not (config / "settings.json").exists(), "settings.json persisted unexpectedly"
            assert snap(project) == {}, f"unexpected project residue: {snap(project)}"
            assert not list(tmp_dir.glob("harnctl-*")) and not list(root.glob("harnctl-*"))
            assert srv.blocked_reqs == [], f"unexpected HTTP requests: {srv.blocked_reqs}"
    finally:
        signal.alarm(0)


run_check()
