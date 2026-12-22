"""Shared PTY, loopback Messages server, and CDP inspector helpers for Claude verification."""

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
import socket
import struct
import subprocess
import sys
import termios
import threading
import time

from verification.fixtures.claude.fixture import binary
from verification.fixtures.claude.process_fixture import cleanup_process_tree, descendants_of

REVISION = os.environ["HARNCTL_TARGET_REVISION"]
TRACE_ARG = Path(sys.argv[2]).resolve(strict=True) if len(sys.argv) > 2 else None
HARNCTL_RAW = [str(binary), "claude"]
READY_TIMEOUT_S = 20.0


def harnctl_with_trace(trace_path: Path) -> list[str]:
    return [str(binary), "claude", f"--trace={trace_path}"]


class LoopbackMessagesServer:
    """Loopback Anthropic Messages SSE server supporting held and ordinary turns."""

    def __init__(self):
        self.lock = threading.Lock()
        self.requests: list[dict] = []
        self.turn_entered = threading.Event()
        self.turn_release = threading.Event()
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
                with outer.lock:
                    outer.requests.append(body)
                messages_json = json.dumps(body.get("messages", []))
                is_hold = "lifetime-hold-turn" in messages_json and "ordinary-after-loss" not in messages_json
                if is_hold:
                    outer.turn_entered.set()
                    if not outer.turn_release.wait(timeout=15.0):
                        return

                try:
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Cache-Control", "no-cache")
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self._event(
                        "message_start",
                        message=dict(
                            id=f"msg_life_{len(outer.requests)}",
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
                except (BrokenPipeError, ConnectionResetError, OSError):
                    pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    @property
    def base_url(self) -> str:
        return f"http://127.0.0.1:{self.server.server_port}"

    def snapshot_len(self) -> int:
        with self.lock:
            return len(self.requests)

    def since(self, idx: int) -> list[dict]:
        with self.lock:
            return list(self.requests[idx:])

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self.turn_release.set()
        self.server.shutdown()
        self.server.server_close()


_probe_cid = 90_000


class InspectorProbe:
    """Minimal RFC 6455 Unix-socket CDP client on the owned disposable runtime."""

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
        return self.call("Runtime.callFunctionOn", params)["result"].get("value")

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
        const key = "__harnctlLifeSub_" + req.kind;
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
                const s = targets[k]["__harnctlLifeSub_" + k];
                out[k] = {subscribes: s.subscribes, unsubscribes: s.unsubscribes, active: s.active};
            }
            return out;
        }
        const s = targets[req.kind]["__harnctlLifeSub_" + req.kind];
        return {subscribes: s.subscribes, unsubscribes: s.unsubscribes, active: s.active};
    }
    if (req.action === "restore") {
        for (const k of kinds) {
            const target = targets[k];
            const key = "__harnctlLifeSub_" + k;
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


def invoke(cwd: Path, env: dict, *args, cmd_prefix: list[str] | None = None, check: bool = True) -> subprocess.CompletedProcess:
    prefix = cmd_prefix or HARNCTL_RAW
    res = subprocess.run(
        [*prefix, *args],
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        timeout=10,
        text=True,
    )
    if check:
        assert res.returncode == 0, (args, res.returncode, res.stderr, res.stdout)
    return res


def invoke_json(cwd: Path, env: dict, *args, cmd_prefix: list[str] | None = None):
    last = None
    for _ in range(5):
        res = invoke(cwd, env, *args, cmd_prefix=cmd_prefix, check=False)
        last = res
        if res.returncode == 0:
            return json.loads(res.stdout)["result"]
        if "Resource temporarily unavailable" not in res.stderr:
            break
        time.sleep(0.1)
    raise AssertionError((args, last.returncode if last else None, last.stderr if last else None))


def next_ndjson(client: subprocess.Popen, timeout: float = 6.0) -> dict:
    assert client.stdout is not None
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        remaining = max(0.0, deadline - time.monotonic())
        if client.stdout.buffer.peek(1) or select.select([client.stdout], [], [], min(remaining, 0.1))[0]:
            line = client.stdout.readline()
            assert line, f"unexpected EOF from {client.args}: stderr={client.stderr.read() if client.stderr else ''}"
            return json.loads(line)
    raise AssertionError(f"timed out waiting for NDJSON from {client.args}")


def read_trace_lines(trace_file: Path) -> list[str]:
    return [line for line in trace_file.read_text(encoding="utf-8").splitlines() if line.strip()]


def assert_new_receipt(trace_file: Path, prev_count: int, binding: str, outcome: str) -> None:
    lines = read_trace_lines(trace_file)
    added = [json.loads(line) for line in lines[prev_count:]]
    assert len(added) == 1, f"expected 1 receipt for {binding}, got {added}"
    expected = {
        "harness": "claude",
        "namespace": "runtime",
        "binding": binding,
        "implementation": "inspector",
        "outcome": outcome,
    }
    assert added[0] == expected, f"unexpected receipt for {binding}: {added[0]}"


def launch_pty(cwd: Path, env: dict, sock: Path | None = None, cmd: list[str] | None = None):
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
    if cmd is not None:
        args = list(cmd)
    else:
        args = [*HARNCTL_RAW, "cli", "launch"]
        if sock is not None:
            args.extend(["--inspect-socket", str(sock)])
        args.extend(["--", "--permission-mode", "acceptEdits"])

    def attach() -> None:
        os.setsid()
        fcntl.ioctl(slave, termios.TIOCSCTTY, 0)

    proc = subprocess.Popen(
        args,
        cwd=cwd,
        env=env,
        stdin=slave,
        stdout=slave,
        stderr=slave,
        preexec_fn=attach,
    )
    os.close(slave)
    output = bytearray()
    output_lock = threading.Lock()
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
                chunk = os.read(master, 8192)
            except OSError as exc:
                if exc.errno in (errno.EIO, errno.EBADF):
                    break
                raise
            if not chunk:
                break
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
    return proc, master, output, output_lock, stop_drain, drainer


def wait_ready(proc, master: int, output: bytearray, output_lock: threading.Lock,
               cwd: Path, env: dict, sock: Path | None = None) -> None:
    deadline = time.monotonic() + READY_TIMEOUT_S
    prompt_marker = "❯".encode("utf-8")
    while time.monotonic() < deadline:
        assert proc.poll() is None, f"claude exited early: {proc.returncode}"
        with output_lock:
            has_prompt = prompt_marker in output
        if sock is not None:
            if has_prompt and sock.exists():
                res = invoke(cwd, env, "runtime", "inspect", "draft", "--socket", str(sock), check=False)
                if res.returncode == 0:
                    return
        elif has_prompt:
            return
        time.sleep(0.05)
    raise TimeoutError(f"target did not become ready (sock={sock})")


@contextmanager
def managed_tui(cwd: Path, env: dict, sock: Path | None = None, cmd: list[str] | None = None):
    proc, master, output, output_lock, stop_drain, drainer = launch_pty(cwd, env, sock=sock, cmd=cmd)
    tracked: list[dict] = []
    master_open = True
    try:
        wait_ready(proc, master, output, output_lock, cwd, env, sock=sock)
        tracked = descendants_of(proc.pid, include_identity=True)

        def close_master() -> None:
            nonlocal master_open
            if master_open:
                stop_drain.set()
                drainer.join(timeout=2)
                os.close(master)
                master_open = False

        yield proc, master, tracked, close_master
    finally:
        stop_drain.set()
        drainer.join(timeout=2)
        if master_open:
            os.close(master)
        cleanup_process_tree(proc, tracked)
