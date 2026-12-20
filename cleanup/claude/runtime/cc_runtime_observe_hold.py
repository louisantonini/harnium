"""Cleanup check for runtime observers and prompt.hold intercepts on abrupt exit, disconnect, and timeout."""

MEMBERS = [
    "prompt.hold",
    "prompt.hold.backspace",
    "turn.observe",
    "queue.observe",
    "subagents.observe",
]

import base64
from contextlib import contextmanager
import errno
import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import select
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time

sys.dont_write_bytecode = True
from fixture import binary

REVISION = os.environ["HARNCTL_TARGET_REVISION"]
TRACE_ARG = Path(sys.argv[2]).resolve(strict=True) if len(sys.argv) > 2 else None
HARNCTL_RAW = [str(binary), "claude"]


def harnctl_with_trace(trace_path: Path) -> list[str]:
    return [str(binary), "claude", f"--trace={trace_path}"]


class HoldAndSubagentServer:
    """Loopback Anthropic Messages SSE server for bounded turn, queue, and subagent transitions."""

    def __init__(self):
        self.turn_entered = threading.Event()
        self.turn_release = threading.Event()
        self.subagent_entered = threading.Event()
        self.subagent_release = threading.Event()
        self.subagent_turn_done = threading.Event()
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def _event(self, kind: str, **fields) -> None:
                data = json.dumps({"type": kind, **fields})
                self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())
                self.wfile.flush()

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length) if length else b"{}"
                path = self.path.split("?")[0]
                if path == "/v1/messages/count_tokens":
                    resp = json.dumps({"input_tokens": 10}).encode()
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(resp)))
                    self.end_headers()
                    self.wfile.write(resp)
                    return
                if path != "/v1/messages":
                    self.send_response(404)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return

                body = json.loads(raw)
                messages_json = json.dumps(body.get("messages", []))
                is_turn_hold = "observe-turn-hold" in messages_json and "queued-after-kill" not in messages_json
                is_subagent_trigger = "observe-subagent-trigger" in messages_json and "tool_result" not in messages_json
                is_subagent_call = "observe-subagent-prompt" in messages_json and "tool_result" not in messages_json
                is_subagent_finish = "observe-subagent-done" in messages_json

                if is_turn_hold:
                    outer.turn_entered.set()
                    if not outer.turn_release.wait(timeout=15.0):
                        return

                try:
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Cache-Control", "no-cache")
                    self.send_header("Connection", "close")
                    self.end_headers()

                    if is_subagent_trigger:
                        self._event(
                            "message_start",
                            message=dict(
                                id="msg_cu_sub_trigger",
                                type="message",
                                role="assistant",
                                model=body.get("model", "claude-test"),
                                content=[],
                                usage=dict(input_tokens=10, output_tokens=0),
                            ),
                        )
                        self._event(
                            "content_block_start",
                            index=0,
                            content_block=dict(type="tool_use", id="toolu_cu_agent_1", name="Agent", input={}),
                        )
                        payload = json.dumps(dict(description="cleanup probe", prompt="observe-subagent-prompt"))
                        self._event(
                            "content_block_delta",
                            index=0,
                            delta=dict(type="input_json_delta", partial_json=payload),
                        )
                        self._event("content_block_stop", index=0)
                        self._event(
                            "message_delta",
                            delta=dict(stop_reason="tool_use", stop_sequence=None),
                            usage=dict(output_tokens=10),
                        )
                        self._event("message_stop")
                        return

                    if is_subagent_call:
                        outer.subagent_entered.set()
                        outer.subagent_release.wait(timeout=15.0)
                        self._event(
                            "message_start",
                            message=dict(
                                id="msg_cu_sub_reply",
                                type="message",
                                role="assistant",
                                model=body.get("model", "claude-test"),
                                content=[],
                                usage=dict(input_tokens=10, output_tokens=0),
                            ),
                        )
                        self._event("content_block_start", index=0, content_block=dict(type="text", text=""))
                        self._event(
                            "content_block_delta",
                            index=0,
                            delta=dict(type="text_delta", text="observe-subagent-done"),
                        )
                        self._event("content_block_stop", index=0)
                        self._event(
                            "message_delta",
                            delta=dict(stop_reason="end_turn", stop_sequence=None),
                            usage=dict(output_tokens=4),
                        )
                        self._event("message_stop")
                        return

                    self._event(
                        "message_start",
                        message=dict(
                            id="msg_cu_ok",
                            type="message",
                            role="assistant",
                            model=body.get("model", "claude-test"),
                            content=[],
                            usage=dict(input_tokens=8, output_tokens=0),
                        ),
                    )
                    self._event("content_block_start", index=0, content_block=dict(type="text", text=""))
                    self._event("content_block_delta", index=0, delta=dict(type="text_delta", text="local-ok"))
                    self._event("content_block_stop", index=0)
                    self._event(
                        "message_delta",
                        delta=dict(stop_reason="end_turn", stop_sequence=None),
                        usage=dict(output_tokens=1),
                    )
                    self._event("message_stop")
                    if is_subagent_finish:
                        outer.subagent_turn_done.set()
                except (BrokenPipeError, ConnectionResetError, OSError):
                    pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    @property
    def base_url(self) -> str:
        return f"http://127.0.0.1:{self.server.server_port}"

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self.turn_release.set()
        self.subagent_release.set()
        self.server.shutdown()
        self.server.server_close()


_probe_cid = 70_000


class InspectorProbe:
    """Minimal RFC 6455 Unix-socket CDP client used only on the owned disposable runtime."""

    def __init__(self, sock_path: Path):
        global _probe_cid
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(5.0)
        self.sock.connect(str(sock_path))
        key = base64.b64encode(os.urandom(16)).decode()
        req = (
            "GET / HTTP/1.1\r\n"
            "Host: localhost\r\n"
            "Upgrade: websocket\r\n"
            "Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\n"
            "Sec-WebSocket-Version: 13\r\n\r\n"
        )
        self.sock.sendall(req.encode())
        buf = b""
        while b"\r\n\r\n" not in buf:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise EOFError("inspector handshake closed")
            buf += chunk
        self._buf = bytearray(buf.split(b"\r\n\r\n", 1)[1])
        _probe_cid = (_probe_cid + 100_000) % 1_900_000_000
        self.cid = _probe_cid

    def _send(self, text: str) -> None:
        payload = text.encode()
        mask = os.urandom(4)
        header = bytearray([0x81])
        n = len(payload)
        if n < 126:
            header.append(0x80 | n)
        elif n < 65536:
            header.append(0x80 | 126)
            header.extend(struct.pack("!H", n))
        else:
            header.append(0x80 | 127)
            header.extend(struct.pack("!Q", n))
        header.extend(mask)
        masked = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
        self.sock.sendall(bytes(header) + masked)

    def _recv_exact(self, n: int) -> bytes:
        while len(self._buf) < n:
            chunk = self.sock.recv(max(4096, n - len(self._buf)))
            if not chunk:
                raise EOFError("inspector disconnected")
            self._buf.extend(chunk)
        out = bytes(self._buf[:n])
        del self._buf[:n]
        return out

    def _recv_text(self) -> str:
        while True:
            b1, b2 = self._recv_exact(2)
            opcode = b1 & 0x0F
            length = b2 & 0x7F
            if length == 126:
                length = struct.unpack("!H", self._recv_exact(2))[0]
            elif length == 127:
                length = struct.unpack("!Q", self._recv_exact(8))[0]
            payload = self._recv_exact(length)
            if opcode == 1:
                return payload.decode()
            if opcode == 8:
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
        for prop in props.get("internalProperties", []):
            if prop.get("name") == "boundThis":
                return prop["value"]["objectId"]
        raise RuntimeError("missing boundThis")

    def eval_on_renderer(self, fn: str, arg=None):
        listener = self.call(
            "Runtime.evaluate",
            {"expression": "process.stdin.listeners('readable').find(f=>f.name==='handleReadable')"},
        )
        terminal = self._bound_this(listener["result"]["objectId"])
        on_input = self.call(
            "Runtime.callFunctionOn",
            {"objectId": terminal, "functionDeclaration": "function(){return this.host.onInput}"},
        )
        renderer = self._bound_this(on_input["result"]["objectId"])
        params = {"objectId": renderer, "functionDeclaration": fn, "returnByValue": True}
        if arg is not None:
            params["arguments"] = [{"value": arg}]
        res = self.call("Runtime.callFunctionOn", params)
        return res["result"].get("value")

    def close(self) -> None:
        try:
            self.sock.sendall(bytes([0x88, 0x80]) + os.urandom(4))
        except OSError:
            pass
        self.sock.close()


WRAP_SUBSCRIBE = """function(req) {
    const stack = [this.container.current];
    const targets = {};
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
    for (const k of kinds) {
        if (!targets[k]) return {error: "missing target " + k};
    }
    if (req.action === "install") {
        const target = targets[req.kind];
        const key = "__harnctlCuSub_" + req.kind;
        if (!target[key]) {
            const orig = target.subscribe;
            const marker = req.marker;
            const stats = {subscribes: 0, unsubscribes: 0, active: 0, orig};
            target.subscribe = function(fn) {
                const tracked = typeof fn === "function" && String(fn).includes(marker);
                if (tracked) {
                    stats.subscribes += 1;
                    stats.active += 1;
                }
                const unsub = orig.call(this, fn);
                if (!tracked) return unsub;
                let done = false;
                return function() {
                    if (!done) {
                        done = true;
                        stats.unsubscribes += 1;
                        stats.active -= 1;
                    }
                    return unsub();
                };
            };
            target[key] = stats;
        }
        const s = target[key];
        return {subscribes: s.subscribes, unsubscribes: s.unsubscribes, active: s.active};
    }
    if (req.action === "read") {
        if (req.kind === "all") {
            const out = {};
            for (const k of kinds) {
                const s = targets[k]["__harnctlCuSub_" + k];
                out[k] = {subscribes: s.subscribes, unsubscribes: s.unsubscribes, active: s.active};
            }
            return out;
        }
        const s = targets[req.kind]["__harnctlCuSub_" + req.kind];
        return {subscribes: s.subscribes, unsubscribes: s.unsubscribes, active: s.active};
    }
    if (req.action === "restore") {
        for (const k of kinds) {
            const target = targets[k];
            const key = "__harnctlCuSub_" + k;
            const s = target[key];
            if (s) {
                target.subscribe = s.orig;
                delete target[key];
            }
        }
        return {restored: true};
    }
    return {error: "unknown action"};
}"""


def probe_renderer(sock: Path, fn: str, arg=None):
    last_err = None
    for _ in range(2):
        probe = InspectorProbe(sock)
        try:
            return probe.eval_on_renderer(fn, arg)
        except TimeoutError as err:
            last_err = err
        finally:
            probe.close()
    raise last_err


def read_trace_lines(trace_file: Path) -> list[str]:
    return [line for line in trace_file.read_text(encoding="utf-8").splitlines() if line.strip()]


def assert_new_receipt(trace_file: Path, prev_count: int, binding: str, outcome: str = "streamed") -> None:
    lines = read_trace_lines(trace_file)
    added = [json.loads(line) for line in lines[prev_count:]]
    assert len(added) == 1, f"expected 1 receipt for {binding}, got {added}"
    rec = added[0]
    expected = {
        "harness": "claude",
        "namespace": "runtime",
        "binding": binding,
        "implementation": "inspector",
        "outcome": outcome,
    }
    assert rec == expected, f"unexpected receipt for {binding}: {rec}"


def next_ndjson(client: subprocess.Popen, timeout: float = 6.0) -> dict:
    assert client.stdout is not None
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        remaining = max(0.0, deadline - time.monotonic())
        if client.stdout.buffer.peek(1) or select.select([client.stdout], [], [], min(remaining, 0.1))[0]:
            line = client.stdout.readline()
            assert line, f"unexpected EOF from {client.args}: stderr={client.stderr.read() if client.stderr else ''}"
            return json.loads(line)
    raise AssertionError(f"timed out after {timeout}s waiting for NDJSON from {client.args}")


def terminate_owned_children(children: list[subprocess.Popen]) -> None:
    for child in children:
        if child.poll() is None:
            child.kill()
        for pipe in (child.stdin, child.stdout, child.stderr):
            if pipe is not None and not pipe.closed:
                pipe.close()
        if child.poll() is None:
            child.wait(timeout=3)


@contextmanager
def launch_tui(home: Path, env: dict, sock: Path):
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
    proc = subprocess.Popen(
        [*HARNCTL_RAW, "cli", "launch", "--inspect-socket", str(sock), "--", "--permission-mode", "acceptEdits"],
        cwd=home,
        env=env,
        stdin=slave,
        stdout=slave,
        stderr=slave,
        start_new_session=True,
    )
    os.close(slave)
    stop_drain = threading.Event()

    def drain_loop() -> None:
        while not stop_drain.is_set():
            try:
                ready = select.select([master], [], [], 0.05)[0]
            except OSError:
                break
            if not ready:
                continue
            try:
                if not os.read(master, 8192):
                    break
            except OSError as exc:
                if exc.errno in (errno.EIO, errno.EBADF):
                    break
                raise

    drainer = threading.Thread(target=drain_loop, daemon=True)
    drainer.start()

    try:
        deadline = time.monotonic() + 20.0
        while time.monotonic() < deadline:
            assert proc.poll() is None, f"claude exited early: {proc.returncode}"
            if sock.exists():
                res = subprocess.run(
                    [*HARNCTL_RAW, "runtime", "inspect", "draft", "--socket", str(sock)],
                    cwd=home,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    timeout=5,
                    text=True,
                )
                if res.returncode == 0:
                    break
            time.sleep(0.05)
        else:
            raise TimeoutError("inspect socket did not become ready")

        def invoke(*args, prefix=None):
            cmd = prefix or HARNCTL_RAW
            res = None
            for _ in range(5):
                res = subprocess.run(
                    [*cmd, *args],
                    cwd=home,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    timeout=10,
                    text=True,
                )
                if res.returncode == 0:
                    return json.loads(res.stdout)["result"]
                if "Resource temporarily unavailable" not in res.stderr:
                    break
                time.sleep(0.1)
            raise AssertionError((args, res.returncode if res else None, res.stderr if res else None))

        yield proc, master, invoke
    finally:
        if proc.poll() is None:
            try:
                os.killpg(proc.pid, signal.SIGTERM)
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait(timeout=3)
            except ProcessLookupError:
                pass
        stop_drain.set()
        drainer.join(timeout=2)
        os.close(master)


def idle_turn_snapshot(*, event: str = "snapshot") -> dict:
    return {
        "event": event,
        "query_active": False,
        "loading": False,
        "external_loading": False,
        "stop_wait_pending": False,
        "idle_compacting": False,
        "submit_count": 0,
        "prompt_marks": 0,
        "last_query_completion_time": 0,
        "last_turn_stop_time": 0,
        "last_turn_end": None,
        "next_step": None,
        "env_onboarding_offered": False,
        "has_abort_controller": False,
        "aborted": None,
        "generation": 0,
        "guard_active": False,
        "guard_running": False,
        "guard_status": "idle",
        "omitted_fields": [],
    }


def verify_observers(root: Path, home: Path, env: dict, sock: Path, proc: subprocess.Popen,
                     inv, srv: HoldAndSubagentServer, trace_file: Path) -> None:
    specs = (
        ("turn", "turn.observe", "query_active", idle_turn_snapshot()),
        ("queue", "queue.observe", "invalid queue snapshot", {"event": "snapshot", "messages": []}),
        ("subagents", "subagents.observe", "invalid subagent count snapshot", {"event": "snapshot", "running": 0}),
    )
    children: list[subprocess.Popen] = []
    installed = False
    try:
        for kind, _, marker, _ in specs:
            stats = probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": kind, "action": "install", "marker": marker})
            assert stats == {"subscribes": 0, "unsubscribes": 0, "active": 0}, (kind, stats)
        installed = True

        # 1. Abrupt downstream stdout disconnect -> clean exit, active==0, explicit receipt.
        for kind, binding, _, snap in specs:
            prev_n = len(read_trace_lines(trace_file))
            before = probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": kind, "action": "read"})
            obs = subprocess.Popen(
                [*harnctl_with_trace(trace_file), "runtime", "observe", kind, "--socket", str(sock)],
                cwd=home,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            children.append(obs)
            rec = next_ndjson(obs)
            assert rec["meta"] == {
                "harness": "claude",
                "namespace": "runtime",
                "binding": binding,
                "implementation": "inspector",
                "outcome": "observed",
            }, rec
            assert rec["result"] == snap, rec
            mid = probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": kind, "action": "read"})
            assert mid == {
                "subscribes": before["subscribes"] + 1,
                "unsubscribes": before["unsubscribes"],
                "active": 1,
            }, (kind, mid)

            obs.stdout.close()
            rc = obs.wait(timeout=4)
            assert rc == 0, f"{binding} disconnect rc={rc} stderr={obs.stderr.read()}"
            after = probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": kind, "action": "read"})
            assert after == {
                "subscribes": before["subscribes"] + 1,
                "unsubscribes": before["unsubscribes"] + 1,
                "active": 0,
            }, (kind, after)
            assert_new_receipt(trace_file, prev_n, binding, "streamed")
            assert proc.poll() is None

        # 2. Surviving peer observers alongside an abrupt SIGKILL on a sibling observer.
        peer_turn = subprocess.Popen(
            [*harnctl_with_trace(trace_file), "runtime", "observe", "turn", "--socket", str(sock)],
            cwd=home,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        peer_queue = subprocess.Popen(
            [*harnctl_with_trace(trace_file), "runtime", "observe", "queue", "--socket", str(sock)],
            cwd=home,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        children.extend([peer_turn, peer_queue])
        assert next_ndjson(peer_turn)["result"] == idle_turn_snapshot()
        assert next_ndjson(peer_queue)["result"] == {"event": "snapshot", "messages": []}

        sib_kill_trace = root / "kill-sibling-turn.trace"
        sib_kill_trace.write_text("", encoding="utf-8")
        doomed_sib = subprocess.Popen(
            [*harnctl_with_trace(sib_kill_trace), "runtime", "observe", "turn", "--socket", str(sock)],
            cwd=home,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        children.append(doomed_sib)
        assert next_ndjson(doomed_sib)["result"] == idle_turn_snapshot()
        mid_all = probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": "all", "action": "read"})
        assert mid_all["turn"]["active"] == 2 and mid_all["queue"]["active"] == 1, mid_all

        doomed_sib.kill()
        assert doomed_sib.wait(timeout=3) == -signal.SIGKILL
        assert sib_kill_trace.read_text(encoding="utf-8") == ""

        time.sleep(3.2)
        deadline = time.monotonic() + 3.0
        while time.monotonic() < deadline:
            cur = probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": "all", "action": "read"})
            if cur["turn"]["active"] == 1 and cur["queue"]["active"] == 1:
                break
            time.sleep(0.4)
        cur = probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": "all", "action": "read"})
        assert cur["turn"]["active"] == 1, (cur, peer_turn.poll(), peer_turn.stderr.read() if peer_turn.poll() is not None else "")
        assert cur["queue"]["active"] == 1, (cur, peer_queue.poll(), peer_queue.stderr.read() if peer_queue.poll() is not None else "")

        # 3. Verify surviving peer observers still receive real turn & queue transitions, then emit receipts.
        inv("runtime", "send", "--socket", str(sock), "--text", "observe-turn-hold")
        assert srv.turn_entered.wait(timeout=8.0), "turn did not reach loopback server"
        t_start = None
        for _ in range(8):
            ev = next_ndjson(peer_turn)
            assert ev["result"]["event"] == "change", ev
            if ev["result"]["query_active"] is True:
                t_start = ev
                break
        assert t_start is not None, "turn.observe did not report query_active=True"

        inv("runtime", "queue", "submit", "--socket", str(sock), "--text", "queued-after-kill")
        q_full = next_ndjson(peer_queue)["result"]
        assert q_full["event"] == "change" and len(q_full["messages"]) == 1, q_full
        assert q_full["messages"][0]["text"] == "queued-after-kill" and q_full["messages"][0]["wait"] is True, q_full

        srv.turn_release.set()
        q_drain = None
        for _ in range(4):
            ev = next_ndjson(peer_queue, timeout=8.0)["result"]
            assert ev["event"] == "change", ev
            if ev == {"event": "change", "messages": []}:
                q_drain = ev
                break
            assert len(ev["messages"]) == 1 and ev["messages"][0]["text"] == "queued-after-kill", ev
        assert q_drain is not None, "queue.observe did not report drained []"
        t_end = None
        for _ in range(8):
            ev = next_ndjson(peer_turn, timeout=8.0)["result"]
            assert ev["event"] == "change", ev
            if ev["query_active"] is False and ev["loading"] is False:
                t_end = ev
                break
        assert t_end is not None, "turn.observe did not report idle after release"

        peer_turn.stdout.close()
        peer_queue.stdout.close()
        assert peer_turn.wait(timeout=4) == 0, peer_turn.stderr.read()
        assert peer_queue.wait(timeout=4) == 0, peer_queue.stderr.read()

        # 4. Verify SIGTERM and SIGKILL lease cleanup across all three observers with positive precondition.
        for sig in (signal.SIGTERM, signal.SIGKILL):
            doomed = []
            for kind, _, _, snap in specs:
                kill_trace = root / f"kill-{kind}-{sig.value}.trace"
                kill_trace.write_text("", encoding="utf-8")
                obs = subprocess.Popen(
                    [*harnctl_with_trace(kill_trace), "runtime", "observe", kind, "--socket", str(sock)],
                    cwd=home,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                )
                children.append(obs)
                ev = next_ndjson(obs)["result"]
                if kind == "turn":
                    assert ev["event"] == "snapshot" and ev["query_active"] is False and ev["loading"] is False, ev
                else:
                    assert ev == snap, ev
                doomed.append((kind, obs, kill_trace))

            pre = probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": "all", "action": "read"})
            for kind, _, _, _ in specs:
                assert pre[kind]["active"] == 1, (kind, sig, pre)

            for _, obs, _ in doomed:
                obs.send_signal(sig)
            for kind, obs, kill_trace in doomed:
                rc = obs.wait(timeout=3)
                assert rc == -sig, (kind, sig, rc)
                assert kill_trace.read_text(encoding="utf-8") == "", (kind, sig, kill_trace.read_text())

            time.sleep(3.2)
            deadline = time.monotonic() + 3.0
            while time.monotonic() < deadline:
                post = probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": "all", "action": "read"})
                if all(post[k]["active"] == 0 for k, _, _, _ in specs):
                    break
                time.sleep(0.4)
            post = probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": "all", "action": "read"})
            for kind, _, _, _ in specs:
                assert post[kind]["active"] == 0 and post[kind]["subscribes"] == post[kind]["unsubscribes"], (
                    kind,
                    sig,
                    post[kind],
                )

        # 5. Verify live subagents.observe 0 -> 1 -> 0 transition and clean receipt.
        prev_sub_n = len(read_trace_lines(trace_file))
        peer_sub = subprocess.Popen(
            [*harnctl_with_trace(trace_file), "runtime", "observe", "subagents", "--socket", str(sock), "--limit", "3"],
            cwd=home,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        children.append(peer_sub)
        assert next_ndjson(peer_sub)["result"] == {"event": "snapshot", "running": 0}
        inv("runtime", "send", "--socket", str(sock), "--text", "observe-subagent-trigger")
        assert srv.subagent_entered.wait(timeout=8.0), "subagent request did not arrive"
        assert next_ndjson(peer_sub, timeout=8.0)["result"] == {"event": "change", "running": 1}
        srv.subagent_release.set()
        assert next_ndjson(peer_sub, timeout=8.0)["result"] == {"event": "change", "running": 0}
        assert srv.subagent_turn_done.wait(timeout=8.0), "main turn after subagent did not finish"
        assert peer_sub.wait(timeout=4) == 0, peer_sub.stderr.read()
        assert_new_receipt(trace_file, prev_sub_n, "subagents.observe", "streamed")

        final_all = probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": "all", "action": "read"})
        for kind, _, _, _ in specs:
            final_stats = final_all[kind]
            assert final_stats["active"] == 0 and final_stats["subscribes"] == final_stats["unsubscribes"], (
                kind,
                final_stats,
            )
    finally:
        srv.turn_release.set()
        srv.subagent_release.set()
        terminate_owned_children(children)
        if installed and proc.poll() is None:
            try:
                probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": "all", "action": "restore"})
            except (OSError, RuntimeError):
                pass


def verify_holds(root: Path, home: Path, env: dict, sock: Path, proc: subprocess.Popen,
                 master: int, inv, trace_file: Path) -> None:
    children: list[subprocess.Popen] = []
    try:
        for subcmd, binding, key_bytes in (
            ("backspace", "prompt.hold.backspace", b"\x7f"),
            ("enter", "prompt.hold", b"\r"),
        ):
            inv("runtime", "draft", "edit", "--socket", str(sock), "--text", "holdme")

            # 1. Held keystroke + clean receipt.
            prev_n = len(read_trace_lines(trace_file))
            held = subprocess.Popen(
                [
                    *harnctl_with_trace(trace_file),
                    "runtime",
                    "intercept",
                    subcmd,
                    "--socket",
                    str(sock),
                    "--expect",
                    "holdme",
                    "--timeout-ms",
                    "2000",
                ],
                cwd=home,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            children.append(held)
            armed = next_ndjson(held)
            assert armed["meta"] == {
                "harness": "claude",
                "namespace": "runtime",
                "binding": binding,
                "implementation": "inspector",
                "outcome": "observed",
            }, armed
            assert armed["result"] == {"event": "armed"}, armed

            # Positive precondition: second concurrent hold must be rejected while armed.
            dup = subprocess.run(
                [*HARNCTL_RAW, "runtime", "intercept", subcmd, "--socket", str(sock), "--expect", "holdme", "--timeout-ms", "200"],
                cwd=home,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                timeout=5,
                text=True,
            )
            assert dup.returncode != 0, dup

            os.write(master, key_bytes)
            assert next_ndjson(held)["result"] == {"event": "held"}
            assert held.wait(timeout=3) == 0, held.stderr.read()
            assert_new_receipt(trace_file, prev_n, binding, "streamed")
            assert inv("runtime", "inspect", "draft", "--socket", str(sock))["text"] == "holdme"

            # 2. Timeout expiry + receipt.
            prev_n = len(read_trace_lines(trace_file))
            expiry = subprocess.run(
                [
                    *harnctl_with_trace(trace_file),
                    "runtime",
                    "intercept",
                    subcmd,
                    "--socket",
                    str(sock),
                    "--expect",
                    "holdme",
                    "--timeout-ms",
                    "150",
                ],
                cwd=home,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                timeout=5,
                text=True,
            )
            assert expiry.returncode == 0, expiry.stderr
            assert [json.loads(line)["result"]["event"] for line in expiry.stdout.splitlines()] == ["armed", "expired"]
            assert_new_receipt(trace_file, prev_n, binding, "streamed")

            # 2b. Draft change while armed disarms cleanly with receipt.
            prev_n = len(read_trace_lines(trace_file))
            changed = subprocess.Popen(
                [
                    *harnctl_with_trace(trace_file),
                    "runtime",
                    "intercept",
                    subcmd,
                    "--socket",
                    str(sock),
                    "--expect",
                    "holdme",
                    "--timeout-ms",
                    "3000",
                ],
                cwd=home,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            children.append(changed)
            assert next_ndjson(changed)["result"] == {"event": "armed"}
            os.write(master, b"!")
            assert next_ndjson(changed)["result"] == {"event": "changed"}
            assert changed.wait(timeout=3) == 0, changed.stderr.read()
            assert_new_receipt(trace_file, prev_n, binding, "streamed")
            assert inv("runtime", "inspect", "draft", "--socket", str(sock))["text"] == "holdme!"
            inv("runtime", "draft", "edit", "--socket", str(sock), "--expect", "holdme!", "--text", "holdme")

            # 3. Abrupt downstream stdout disconnect while armed + receipt + immediate re-arm.
            prev_n = len(read_trace_lines(trace_file))
            disc = subprocess.Popen(
                [
                    *harnctl_with_trace(trace_file),
                    "runtime",
                    "intercept",
                    subcmd,
                    "--socket",
                    str(sock),
                    "--expect",
                    "holdme",
                    "--timeout-ms",
                    "5000",
                ],
                cwd=home,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            children.append(disc)
            assert next_ndjson(disc)["result"] == {"event": "armed"}
            disc.stdout.close()
            assert disc.wait(timeout=3) == 0, disc.stderr.read()
            assert_new_receipt(trace_file, prev_n, binding, "streamed")

            rearm = subprocess.run(
                [*HARNCTL_RAW, "runtime", "intercept", subcmd, "--socket", str(sock), "--expect", "holdme", "--timeout-ms", "100"],
                cwd=home,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                timeout=5,
                text=True,
            )
            assert rearm.returncode == 0, rearm.stderr
            assert [json.loads(line)["result"]["event"] for line in rearm.stdout.splitlines()] == ["armed", "expired"]

            # 4. Abrupt SIGTERM and SIGKILL while armed -> lease cleanup + real keystroke recovery.
            for sig in (signal.SIGTERM, signal.SIGKILL):
                kill_trace = root / f"kill-{subcmd}-{sig.value}.trace"
                kill_trace.write_text("", encoding="utf-8")
                doomed = subprocess.Popen(
                    [
                        *harnctl_with_trace(kill_trace),
                        "runtime",
                        "intercept",
                        subcmd,
                        "--socket",
                        str(sock),
                        "--expect",
                        "holdme",
                        "--timeout-ms",
                        "8000",
                    ],
                    cwd=home,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                )
                children.append(doomed)
                assert next_ndjson(doomed)["result"] == {"event": "armed"}
                doomed.send_signal(sig)
                assert doomed.wait(timeout=3) == -sig
                assert kill_trace.read_text(encoding="utf-8") == ""

                deadline = time.monotonic() + 3.5
                while time.monotonic() < deadline:
                    probe_rearm = subprocess.run(
                        [*HARNCTL_RAW, "runtime", "intercept", subcmd, "--socket", str(sock), "--expect", "holdme", "--timeout-ms", "80"],
                        cwd=home,
                        env=env,
                        stdin=subprocess.DEVNULL,
                        capture_output=True,
                        timeout=5,
                        text=True,
                    )
                    if probe_rearm.returncode == 0:
                        assert [json.loads(line)["result"]["event"] for line in probe_rearm.stdout.splitlines()] == ["armed", "expired"]
                        break
                    time.sleep(0.1)
                else:
                    raise AssertionError(f"{binding} guard did not expire after {sig}")

            # Confirm normal keystroke behavior is restored after all abrupt hold exits.
            os.write(master, key_bytes)
            expected_after = "holdm" if subcmd == "backspace" else ""
            deadline = time.monotonic() + 5.0
            while time.monotonic() < deadline:
                if inv("runtime", "inspect", "draft", "--socket", str(sock))["text"] == expected_after:
                    break
                time.sleep(0.05)
            assert inv("runtime", "inspect", "draft", "--socket", str(sock))["text"] == expected_after
            if subcmd == "enter":
                deadline = time.monotonic() + 5.0
                while time.monotonic() < deadline:
                    st = inv("runtime", "inspect", "turn.status", "--socket", str(sock))
                    if not st["query_active"] and not st["loading"]:
                        break
                    time.sleep(0.05)
                assert st["query_active"] is False and st["loading"] is False, st
            else:
                inv("runtime", "draft", "edit", "--socket", str(sock), "--expect", "holdm", "--text", "")
            assert proc.poll() is None
    finally:
        terminate_owned_children(children)


def run_check() -> None:
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-cu-") as tmp:
        os.chmod(tmp, 0o700)
        root = Path(tmp).resolve()
        home = root / "home"
        config = root / "config"
        tmp_dir = root / "tmp"
        home.mkdir(mode=0o700)
        config.mkdir(mode=0o700)
        tmp_dir.mkdir(mode=0o700)
        trace_file = TRACE_ARG or (root / "trace.jsonl")
        if not trace_file.exists():
            trace_file.touch(mode=0o600)

        (config / ".claude.json").write_text(
            json.dumps(
                dict(
                    hasCompletedOnboarding=True,
                    theme="dark",
                    lastOnboardingVersion=REVISION,
                    projects={str(home): dict(hasTrustDialogAccepted=True)},
                )
            )
        )

        with HoldAndSubagentServer() as srv:
            env = dict(
                PATH=os.environ["PATH"],
                HOME=str(home),
                XDG_CONFIG_HOME=str(home),
                XDG_CACHE_HOME=str(home),
                TMPDIR=str(tmp_dir),
                CLAUDE_CONFIG_DIR=str(config),
                ANTHROPIC_AUTH_TOKEN="local-test",
                ANTHROPIC_BASE_URL=srv.base_url,
                DISABLE_AUTOUPDATER="1",
                CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
                TERM="xterm-256color",
            )

            with launch_tui(home, env, root / "s1.sock") as (proc, master, inv):
                verify_observers(root, home, env, root / "s1.sock", proc, inv, srv, trace_file)
                verify_holds(root, home, env, root / "s1.sock", proc, master, inv, trace_file)
                assert not (config / "settings.json").exists(), "unexpected settings.json persisted"
                assert proc.poll() is None

            # Fresh launch in the same home/config must observe clean initial state and no leaked guards.
            with launch_tui(home, env, root / "s2.sock") as (proc2, _, inv2):
                s2 = root / "s2.sock"
                assert inv2("runtime", "inspect", "draft", "--socket", str(s2))["text"] == ""
                assert inv2("runtime", "inspect", "turn.active", "--socket", str(s2))["active"] is False
                assert inv2("runtime", "inspect", "queue", "--socket", str(s2)) == {"messages": []}
                assert inv2("runtime", "inspect", "subagents", "--socket", str(s2)) == {"running": 0, "subagents": []}
                for kind, expected_snap in (
                    ("turn", idle_turn_snapshot()),
                    ("queue", {"event": "snapshot", "messages": []}),
                    ("subagents", {"event": "snapshot", "running": 0}),
                ):
                    fresh_obs = subprocess.run(
                        [*HARNCTL_RAW, "runtime", "observe", kind, "--socket", str(s2), "--limit", "1"],
                        cwd=home,
                        env=env,
                        stdin=subprocess.DEVNULL,
                        capture_output=True,
                        timeout=5,
                        text=True,
                    )
                    assert fresh_obs.returncode == 0, fresh_obs.stderr
                    assert json.loads(fresh_obs.stdout)["result"] == expected_snap
                assert not (config / "settings.json").exists()
                assert proc2.poll() is None


run_check()
