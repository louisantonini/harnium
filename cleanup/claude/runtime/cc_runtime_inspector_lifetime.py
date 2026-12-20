"""Cleanup check for Claude runtime inspector lifetime, socket ownership, sibling isolation, reattachment, and observer interruption."""

MEMBERS = [
    "turn.observe",
    "queue.observe",
    "subagents.observe",
    "prompt.hold",
    "prompt.hold.backspace",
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
import stat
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
SCRIPT_DEADLINE_S = 140
READY_TIMEOUT_S = 20.0
ALLOWED_NATIVE_HELPER_ARGS = "caffeinate -i -t 300"


def harnctl_with_trace(trace_path: Path) -> list[str]:
    return [str(binary), "claude", f"--trace={trace_path}"]


def _ps_field(pid: int, field: str) -> str:
    res = subprocess.run(["ps", "-p", str(pid), "-o", f"{field}="], capture_output=True, text=True, timeout=5)
    return res.stdout.strip() if res.returncode == 0 else ""


def ps_info(pid: int, *, include_identity: bool = False) -> dict | None:
    res = subprocess.run(
        ["ps", "-p", str(pid), "-o", "pid=,ppid=,pgid=,stat=,comm="],
        capture_output=True,
        text=True,
        timeout=5,
    )
    out = res.stdout.strip()
    if res.returncode != 0 or not out:
        return None
    parts = out.split(None, 4)
    if len(parts) < 5:
        return None
    info = {
        "pid": int(parts[0]),
        "ppid": int(parts[1]),
        "pgid": int(parts[2]),
        "stat": parts[3],
        "comm": parts[4].strip(),
    }
    if include_identity:
        info["lstart"] = _ps_field(pid, "lstart")
        info["args"] = _ps_field(pid, "args")
    return info


def process_table() -> list[dict]:
    res = subprocess.run(["ps", "-axo", "pid=,ppid=,pgid=,stat=,comm="], capture_output=True, text=True, timeout=5)
    if res.returncode != 0:
        return []
    rows = []
    for line in res.stdout.splitlines():
        parts = line.split(None, 4)
        if len(parts) < 5:
            continue
        try:
            rows.append(
                {
                    "pid": int(parts[0]),
                    "ppid": int(parts[1]),
                    "pgid": int(parts[2]),
                    "stat": parts[3],
                    "comm": parts[4].strip(),
                }
            )
        except ValueError:
            continue
    return rows


def descendants_of(root_pid: int, *, include_identity: bool = False) -> list[dict]:
    by_ppid: dict[int, list[dict]] = {}
    for row in process_table():
        by_ppid.setdefault(row["ppid"], []).append(row)
    found = []
    queue = list(by_ppid.get(root_pid, []))
    seen = {root_pid}
    while queue:
        cur = queue.pop(0)
        if cur["pid"] in seen:
            continue
        seen.add(cur["pid"])
        if include_identity:
            enriched = ps_info(cur["pid"], include_identity=True)
            if enriched is not None:
                cur = enriched
        found.append(cur)
        queue.extend(by_ppid.get(cur["pid"], []))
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


def _verify_owned(cur: dict, expected: dict, root_pgid: int) -> None:
    if cur["pgid"] != root_pgid:
        raise RuntimeError(f"refusing to signal process outside owned pgid {root_pgid}: {cur}")
    if expected.get("lstart") and cur.get("lstart") != expected["lstart"]:
        raise RuntimeError(f"refusing to signal PID-reused process {cur} (expected {expected['lstart']})")
    if cur["comm"] != expected["comm"] or cur.get("args") != expected.get("args"):
        raise RuntimeError(f"refusing to signal mismatched process {cur} (expected {expected})")


def reap_owned_pid(expected: dict, root_pgid: int) -> None:
    pid = expected["pid"]
    cur = ps_info(pid, include_identity=True)
    if cur is None:
        return
    _verify_owned(cur, expected, root_pgid)
    try:
        os.kill(pid, signal.SIGTERM)
    except ProcessLookupError:
        return
    deadline = time.monotonic() + 1.5
    while time.monotonic() < deadline:
        if is_gone(pid):
            return
        time.sleep(0.05)
    cur = ps_info(pid, include_identity=True)
    if cur is None:
        return
    _verify_owned(cur, expected, root_pgid)
    try:
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        return
    deadline = time.monotonic() + 1.0
    while time.monotonic() < deadline:
        if is_gone(pid):
            return
        time.sleep(0.05)


def collect_survivors(root_pid: int, tracked: list[dict]) -> list[dict]:
    seen = {root_pid}
    candidates = []
    for row in tracked + descendants_of(root_pid) + [r for r in process_table() if r["pgid"] == root_pid]:
        pid = row["pid"]
        if pid in seen:
            continue
        seen.add(pid)
        info = ps_info(pid, include_identity=True)
        if info is not None:
            candidates.append(info)
    return candidates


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
        pid = p["pid"]
        if pid in seen:
            continue
        seen.add(pid)
        reap_owned_pid(p, proc.pid)
    assert not pgid_alive(proc.pid), f"owned pgid {proc.pid} still alive after cleanup"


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


def terminate_owned_children(children: list[subprocess.Popen]) -> None:
    for child in children:
        if child.poll() is None:
            child.kill()
        for pipe in (child.stdin, child.stdout, child.stderr):
            if pipe is not None and not pipe.closed:
                pipe.close()
        if child.poll() is None:
            child.wait(timeout=3)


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


def launch_pty(cwd: Path, env: dict, sock: Path | None = None):
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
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
def managed_tui(cwd: Path, env: dict, sock: Path | None = None):
    proc, master, output, output_lock, stop_drain, drainer = launch_pty(cwd, env, sock=sock)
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


def verify_socket_fails_closed(cwd: Path, env: dict, sock_path: Path) -> None:
    b = invoke_json(cwd, env, "bindings", "--socket", str(sock_path))
    assert b["interfaces"]["runtime"]["draft"]["available"] is False, b["interfaces"]["runtime"]["draft"]
    assert invoke(cwd, env, "runtime", "inspect", "draft", "--socket", str(sock_path), check=False).returncode != 0
    reuse = invoke(cwd, env, "cli", "launch", "--inspect-socket", str(sock_path), check=False)
    assert reuse.returncode != 0 and "unused" in reuse.stderr, (reuse.returncode, reuse.stderr)


def verify_leftover_socket(cwd: Path, env: dict, sock_path: Path) -> None:
    """On macOS arm64 Claude 2.1.332, target exits leave an unreachable socket file; verify non-reuse without mutation."""
    st = sock_path.lstat()
    assert stat.S_ISSOCK(st.st_mode) and st.st_uid == os.geteuid(), st
    before = (st.st_ino, st.st_mode, st.st_mtime_ns)
    verify_socket_fails_closed(cwd, env, sock_path)
    st_after = sock_path.lstat()
    assert (st_after.st_ino, st_after.st_mode, st_after.st_mtime_ns) == before, "reuse check mutated leftover socket"


def verify_socket_ownership_and_prelaunch(root: Path, project: Path, env: dict, srv: LoopbackMessagesServer) -> None:
    req_before = srv.snapshot_len()
    pub_dir = root / "public_dir"
    pub_dir.mkdir(mode=0o755)
    os.chmod(pub_dir, 0o755)
    res_pub = invoke(project, env, "cli", "launch", "--inspect-socket", str(pub_dir / "bad.sock"), check=False)
    assert res_pub.returncode != 0 and "private (0700)" in res_pub.stderr, res_pub.stderr
    assert not (pub_dir / "bad.sock").exists()

    existing_file = root / "existing.sock"
    existing_file.write_bytes(b"keep-bytes")
    res_exist = invoke(project, env, "cli", "launch", "--inspect-socket", str(existing_file), check=False)
    assert res_exist.returncode != 0 and "unused" in res_exist.stderr, res_exist.stderr
    assert existing_file.read_bytes() == b"keep-bytes"
    assert invoke(project, env, "runtime", "inspect", "draft", "--socket", str(existing_file), check=False).returncode != 0

    long_sock = root / ("a" * 100 + ".sock")
    res_long = invoke(project, env, "cli", "launch", "--inspect-socket", str(long_sock), check=False)
    assert res_long.returncode != 0, res_long.stderr

    bad_char_sock = root / "bad$char.sock"
    res_char = invoke(project, env, "cli", "launch", "--inspect-socket", str(bad_char_sock), check=False)
    assert res_char.returncode != 0, res_char.stderr

    assert srv.snapshot_len() == req_before


def verify_pre_ready_startup_loss(root: Path, project: Path, env: dict) -> None:
    for idx, (wait_sock, mode) in enumerate(
        ((False, "sigterm"), (False, "sigkill"), (True, "sigterm"), (True, "sigkill"), (True, "disconnect"))
    ):
        sock = root / f"pre-{idx}.sock"
        proc, master, _, _, stop_drain, drainer = launch_pty(project, env, sock=sock)
        tracked: list[dict] = []
        master_open = True
        try:
            if wait_sock:
                sock_deadline = time.monotonic() + 5.0
                while time.monotonic() < sock_deadline and not sock.exists():
                    assert proc.poll() is None, f"pre-ready {mode} exited before socket bind"
                    time.sleep(0.01)
                assert sock.exists(), f"socket did not appear within 5s for pre-ready {mode}"
                tracked = descendants_of(proc.pid, include_identity=True)
            if mode == "sigterm":
                os.kill(proc.pid, signal.SIGTERM)
            elif mode == "sigkill":
                os.kill(proc.pid, signal.SIGKILL)
            else:
                stop_drain.set()
                drainer.join(timeout=2)
                os.close(master)
                master_open = False

            deadline = time.monotonic() + 8.0
            while time.monotonic() < deadline and proc.poll() is None:
                time.sleep(0.05)
            rc = proc.poll()
            assert rc is not None, f"pre-ready wait_sock={wait_sock} {mode} failed to exit"
            if mode == "sigterm":
                assert rc in (-signal.SIGTERM, 143), rc
            elif mode == "sigkill":
                assert rc == -signal.SIGKILL, rc
            else:
                assert rc in (0, 129, -signal.SIGHUP), rc

            settle = time.monotonic() + 2.0
            while time.monotonic() < settle:
                if is_gone(proc.pid) and not collect_survivors(proc.pid, tracked) and not pgid_alive(proc.pid):
                    break
                time.sleep(0.05)
            assert is_gone(proc.pid)
            assert not collect_survivors(proc.pid, tracked)
            assert not pgid_alive(proc.pid)

            if sock.exists() or sock.is_symlink():
                verify_leftover_socket(project, env, sock)
        finally:
            stop_drain.set()
            drainer.join(timeout=2)
            if master_open:
                os.close(master)
            cleanup_process_tree(proc, tracked)


def verify_sigint_interruption(root: Path, project: Path, env: dict, sock: Path, master: int) -> None:
    specs = (
        ("turn", "query_active", {"event": "snapshot", "query_active": False, "loading": False, "generation": 0}),
        ("queue", "invalid queue snapshot", {"event": "snapshot", "messages": []}),
        ("subagents", "invalid subagent count snapshot", {"event": "snapshot", "running": 0}),
    )
    children: list[subprocess.Popen] = []
    try:
        for kind, _, snap in specs:
            sigint_trace = root / f"sigint-{kind}.trace"
            sigint_trace.write_text("", encoding="utf-8")
            obs = subprocess.Popen(
                [*harnctl_with_trace(sigint_trace), "runtime", "observe", kind, "--socket", str(sock)],
                cwd=project,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            children.append(obs)
            ev = next_ndjson(obs)["result"]
            for k, v in snap.items():
                assert ev[k] == v, (kind, k, ev, snap)
            assert probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": kind, "action": "read"})["active"] == 1
            obs.send_signal(signal.SIGINT)
            assert obs.wait(timeout=3) == -signal.SIGINT
            assert sigint_trace.read_text(encoding="utf-8") == "", f"unexpected trace on SIGINT for {kind}"

        deadline = time.monotonic() + 5.0
        while time.monotonic() < deadline:
            stats = probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": "all", "action": "read"})
            if all(stats[k]["active"] == 0 for k, _, _ in specs):
                break
            time.sleep(0.3)
        stats = probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": "all", "action": "read"})
        for kind, _, _ in specs:
            assert stats[kind]["active"] == 0 and stats[kind]["subscribes"] == stats[kind]["unsubscribes"], (kind, stats[kind])

        for subcmd, key_bytes in (("backspace", b"\x7f"), ("enter", b"\r")):
            invoke_json(project, env, "runtime", "draft", "edit", "--socket", str(sock), "--text", "holdme")
            hold_trace = root / f"sigint-hold-{subcmd}.trace"
            hold_trace.write_text("", encoding="utf-8")
            hold = subprocess.Popen(
                [
                    *harnctl_with_trace(hold_trace),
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
                cwd=project,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            children.append(hold)
            assert next_ndjson(hold)["result"] == {"event": "armed"}
            dup = invoke(
                project,
                env,
                "runtime",
                "intercept",
                subcmd,
                "--socket",
                str(sock),
                "--expect",
                "holdme",
                "--timeout-ms",
                "200",
                check=False,
            )
            assert dup.returncode != 0
            hold.send_signal(signal.SIGINT)
            assert hold.wait(timeout=3) == -signal.SIGINT
            assert hold_trace.read_text(encoding="utf-8") == ""

            deadline = time.monotonic() + 3.5
            while time.monotonic() < deadline:
                rearm = invoke(
                    project,
                    env,
                    "runtime",
                    "intercept",
                    subcmd,
                    "--socket",
                    str(sock),
                    "--expect",
                    "holdme",
                    "--timeout-ms",
                    "80",
                    check=False,
                )
                if rearm.returncode == 0:
                    assert [json.loads(l)["result"]["event"] for l in rearm.stdout.splitlines()] == ["armed", "expired"]
                    break
                time.sleep(0.1)
            else:
                raise AssertionError(f"hold {subcmd} guard did not expire after SIGINT")

            os.write(master, key_bytes)
            expected = "holdm" if subcmd == "backspace" else ""
            deadline = time.monotonic() + 5.0
            while time.monotonic() < deadline:
                if invoke_json(project, env, "runtime", "inspect", "draft", "--socket", str(sock))["text"] == expected:
                    break
                time.sleep(0.05)
            assert invoke_json(project, env, "runtime", "inspect", "draft", "--socket", str(sock))["text"] == expected
            if subcmd == "backspace":
                invoke_json(project, env, "runtime", "draft", "edit", "--socket", str(sock), "--expect", "holdm", "--text", "")
            else:
                deadline = time.monotonic() + 5.0
                while time.monotonic() < deadline:
                    st = invoke_json(project, env, "runtime", "inspect", "turn.status", "--socket", str(sock))
                    if not st["query_active"] and not st["loading"]:
                        break
                    time.sleep(0.05)
    finally:
        terminate_owned_children(children)


def run_check() -> None:
    def _on_alarm(signum, frame):
        raise TimeoutError(f"cc_runtime_inspector_lifetime exceeded {SCRIPT_DEADLINE_S}s deadline")

    signal.signal(signal.SIGALRM, _on_alarm)
    signal.alarm(SCRIPT_DEADLINE_S)
    try:
        with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-cu-") as tmp, LoopbackMessagesServer() as srv:
            os.chmod(tmp, 0o700)
            root = Path(tmp).resolve()
            project = root / "project"
            home = root / "home"
            config = root / "config"
            tmp_dir = root / "tmp"
            for d in (project, home, config, tmp_dir):
                d.mkdir(mode=0o700)

            (config / ".claude.json").write_text(
                json.dumps(
                    {
                        "hasCompletedOnboarding": True,
                        "theme": "dark",
                        "lastOnboardingVersion": REVISION,
                        "projects": {str(project): {"hasTrustDialogAccepted": True}},
                    }
                ),
                encoding="utf-8",
            )
            trace_file = TRACE_ARG or (root / "trace.jsonl")
            if not trace_file.exists():
                trace_file.touch(mode=0o600)

            env = {
                "PATH": os.environ["PATH"],
                "HOME": str(home),
                "XDG_CONFIG_HOME": str(home),
                "XDG_CACHE_HOME": str(home),
                "TMPDIR": str(tmp_dir),
                "CLAUDE_CONFIG_DIR": str(config),
                "ANTHROPIC_AUTH_TOKEN": "local-test",
                "ANTHROPIC_BASE_URL": srv.base_url,
                "DISABLE_AUTOUPDATER": "1",
                "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
                "TERM": "xterm-256color",
            }

            verify_socket_ownership_and_prelaunch(root, project, env, srv)
            verify_pre_ready_startup_loss(root, project, env)

            sock_a = root / "a.sock"
            children: list[subprocess.Popen] = []
            with managed_tui(project, env, sock=sock_a) as (proc_a, master_a, _, _):
                st_a = sock_a.lstat()
                assert stat.S_ISSOCK(st_a.st_mode) and st_a.st_uid == os.geteuid()

                # Symlink to live socket must fail closed on both launch and connect.
                sym_sock = root / "sym.sock"
                sym_sock.symlink_to(sock_a)
                assert invoke(project, env, "cli", "launch", "--inspect-socket", str(sym_sock), check=False).returncode != 0
                assert invoke(project, env, "runtime", "inspect", "draft", "--socket", str(sym_sock), check=False).returncode != 0
                assert sym_sock.is_symlink() and sym_sock.resolve() == sock_a

                sock_c = root / "c.sock"
                with (
                    managed_tui(project, env, sock=None) as (proc_b, master_b, _, _),
                    managed_tui(project, env, sock=sock_c) as (proc_c, master_c, _, _),
                ):
                    disc_none = invoke_json(project, env, "registry", "session", "discover", "--project", str(project))
                    assert all(
                        s["attachment"]["available"] is False
                        and s["attachment"]["reason"] == "inspector_not_activated_or_unspecified"
                        for s in disc_none["sessions"]
                    ), disc_none

                    disc = invoke_json(project, env, "registry", "session", "discover", "--project", str(project), "--socket", str(sock_a))
                    by_pid = {s["pid"]: s for s in disc["sessions"]}
                    assert {proc_a.pid, proc_b.pid, proc_c.pid}.issubset(by_pid), by_pid
                    row_a = by_pid[proc_a.pid]
                    row_b = by_pid[proc_b.pid]
                    row_c = by_pid[proc_c.pid]
                    assert row_a["attachment"] == {
                        "available": True,
                        "kind": "inspector",
                        "reason": None,
                        "socket": str(sock_a),
                    }, row_a
                    for sib_row in (row_b, row_c):
                        assert sib_row["attachment"] == {
                            "available": False,
                            "kind": "inspector",
                            "reason": "socket_belongs_to_other_instance",
                            "socket": None,
                        }, sib_row
                    assert len({row_a["session_id"], row_b["session_id"], row_c["session_id"]}) == 3
                    info_a0 = ps_info(proc_a.pid, include_identity=True)
                    info_b0 = ps_info(proc_b.pid, include_identity=True)
                    info_c0 = ps_info(proc_c.pid, include_identity=True)

                    # Cross-instance socket access must fail closed in both directions.
                    for bad_sock, bad_id in ((sock_a, row_b["id"]), (sock_a, row_c["id"]), (sock_c, row_a["id"])):
                        assert (
                            invoke(
                                project,
                                env,
                                "runtime",
                                "inspect",
                                "draft",
                                "--socket",
                                str(bad_sock),
                                "--instance",
                                bad_id,
                                check=False,
                            ).returncode
                            != 0
                        )
                    b_live = invoke_json(project, env, "bindings", "--socket", str(sock_a), "--instance", row_a["id"])
                    assert b_live["interfaces"]["runtime"]["turn.observe"]["available"] is True

                    # Install in-process subscription wrappers on Target A.
                    for kind, marker in (
                        ("turn", "query_active"),
                        ("queue", "invalid queue snapshot"),
                        ("subagents", "invalid subagent count snapshot"),
                    ):
                        assert probe_renderer(sock_a, WRAP_SUBSCRIBE, {"kind": kind, "action": "install", "marker": marker}) == {
                            "subscribes": 0,
                            "unsubscribes": 0,
                            "active": 0,
                        }

                    try:
                        # 1. Observer/hold SIGINT interruption (trace impossible -> independent evidence).
                        verify_sigint_interruption(root, project, env, sock_a, master_a)

                        # 2. Loss of controller & observer mid-turn -> reattachment -> surviving target recovery.
                        doomed_turn_trace = root / "midturn-kill.trace"
                        doomed_turn_trace.write_text("", encoding="utf-8")
                        doomed_obs = subprocess.Popen(
                            [*harnctl_with_trace(doomed_turn_trace), "runtime", "observe", "turn", "--socket", str(sock_a)],
                            cwd=project,
                            env=env,
                            stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE,
                            text=True,
                        )
                        surv_q_trace = len(read_trace_lines(trace_file))
                        surv_queue = subprocess.Popen(
                            [*harnctl_with_trace(trace_file), "runtime", "observe", "queue", "--socket", str(sock_a)],
                            cwd=project,
                            env=env,
                            stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE,
                            text=True,
                        )
                        surv_sub = subprocess.Popen(
                            [*harnctl_with_trace(trace_file), "runtime", "observe", "subagents", "--socket", str(sock_a)],
                            cwd=project,
                            env=env,
                            stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE,
                            text=True,
                        )
                        children.extend([doomed_obs, surv_queue, surv_sub])
                        assert next_ndjson(doomed_obs)["result"]["query_active"] is False
                        assert next_ndjson(surv_queue)["result"] == {"event": "snapshot", "messages": []}
                        assert next_ndjson(surv_sub)["result"] == {"event": "snapshot", "running": 0}

                        raw_ctrl = InspectorProbe(sock_a)
                        assert raw_ctrl.call("Runtime.evaluate", {"expression": "process.pid", "returnByValue": True})["result"]["value"] == proc_a.pid

                        invoke_json(project, env, "runtime", "send", "--socket", str(sock_a), "--text", "lifetime-hold-turn")
                        assert srv.turn_entered.wait(timeout=8.0)
                        for _ in range(8):
                            ev_d = next_ndjson(doomed_obs)["result"]
                            if ev_d["query_active"] is True:
                                break
                        else:
                            raise AssertionError(f"doomed_obs did not reach query_active=True: {ev_d}")

                        # Abruptly lose both the mid-turn observer (SIGKILL) and raw CDP controller (raw TCP close).
                        doomed_obs.kill()
                        assert doomed_obs.wait(timeout=3) == -signal.SIGKILL
                        assert doomed_turn_trace.read_text(encoding="utf-8") == ""
                        raw_ctrl.sock.close()

                        deadline = time.monotonic() + 5.0
                        while time.monotonic() < deadline:
                            mid_stats = probe_renderer(sock_a, WRAP_SUBSCRIBE, {"kind": "all", "action": "read"})
                            if mid_stats["turn"]["active"] == 0:
                                break
                            time.sleep(0.3)
                        mid_stats = probe_renderer(sock_a, WRAP_SUBSCRIBE, {"kind": "all", "action": "read"})
                        assert mid_stats["turn"]["active"] == 0 and mid_stats["queue"]["active"] == 1 and mid_stats["subagents"]["active"] == 1, mid_stats

                        # Reattach new client & observer while turn is still active; verify same process & session identity.
                        disc_mid = invoke_json(project, env, "registry", "session", "discover", "--project", str(project), "--socket", str(sock_a))
                        row_a_mid = next(s for s in disc_mid["sessions"] if s["pid"] == proc_a.pid)
                        assert row_a_mid["id"] == row_a["id"] and row_a_mid["session_id"] == row_a["session_id"]
                        assert ps_info(proc_a.pid, include_identity=True)["lstart"] == info_a0["lstart"]

                        reattached_obs = subprocess.Popen(
                            [*harnctl_with_trace(trace_file), "runtime", "observe", "turn", "--socket", str(sock_a)],
                            cwd=project,
                            env=env,
                            stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE,
                            text=True,
                        )
                        children.append(reattached_obs)
                        snap_mid = next_ndjson(reattached_obs)
                        assert snap_mid["result"]["event"] == "snapshot" and snap_mid["result"]["query_active"] is True, snap_mid

                        invoke_json(project, env, "runtime", "queue", "submit", "--socket", str(sock_a), "--text", "queued-during-reattach")
                        q_reattach = next_ndjson(surv_queue)["result"]
                        assert q_reattach["event"] == "change" and len(q_reattach["messages"]) == 1, q_reattach
                        assert q_reattach["messages"][0]["text"] == "queued-during-reattach" and q_reattach["messages"][0]["wait"] is True, q_reattach

                        srv.turn_release.set()
                        q_drained = False
                        for _ in range(4):
                            q_ev = next_ndjson(surv_queue, timeout=8.0)["result"]
                            assert q_ev["event"] == "change", q_ev
                            if q_ev == {"event": "change", "messages": []}:
                                q_drained = True
                                break
                            assert len(q_ev["messages"]) == 1 and q_ev["messages"][0]["text"] == "queued-during-reattach", q_ev
                        assert q_drained, "surv_queue did not report drained []"
                        t_reattach = None
                        for _ in range(8):
                            ev = next_ndjson(reattached_obs, timeout=8.0)["result"]
                            assert ev["event"] == "change", ev
                            if ev["query_active"] is False and ev["loading"] is False:
                                t_reattach = ev
                                break
                        assert t_reattach is not None, "reattached turn.observe did not report idle"
                        surv_queue.stdout.close()
                        assert surv_queue.wait(timeout=4) == 0, surv_queue.stderr.read()
                        reattached_obs.stdout.close()
                        assert reattached_obs.wait(timeout=4) == 0, reattached_obs.stderr.read()
                        surv_sub.stdout.close()
                        assert surv_sub.wait(timeout=4) == 0, surv_sub.stderr.read()
                        # All 3 observers emitted streamed receipts on trace_file.
                        recent = [json.loads(l)["binding"] for l in read_trace_lines(trace_file)[surv_q_trace:]]
                        assert sorted(recent) == ["queue.observe", "subagents.observe", "turn.observe"], recent

                        # Surviving target returns to ordinary PTY turn behavior.
                        req_n = srv.snapshot_len()
                        os.write(master_a, b"ordinary-after-loss\r")
                        deadline = time.monotonic() + 8.0
                        while time.monotonic() < deadline:
                            if any("ordinary-after-loss" in json.dumps(r.get("messages", [])) for r in srv.since(req_n)):
                                st = invoke_json(project, env, "runtime", "inspect", "turn.status", "--socket", str(sock_a))
                                if not st["query_active"] and not st["loading"]:
                                    break
                            time.sleep(0.05)
                        assert any("ordinary-after-loss" in json.dumps(r.get("messages", [])) for r in srv.since(req_n))

                        # Sibling B (ordinary uninstrumented launch in same project) remains unaffected & interactive.
                        req_b = srv.snapshot_len()
                        os.write(master_b, b"sibling-still-healthy\r")
                        deadline = time.monotonic() + 8.0
                        while time.monotonic() < deadline:
                            if any("sibling-still-healthy" in json.dumps(r.get("messages", [])) for r in srv.since(req_b)):
                                break
                            time.sleep(0.05)
                        assert any("sibling-still-healthy" in json.dumps(r.get("messages", [])) for r in srv.since(req_b))
                        assert ps_info(proc_b.pid, include_identity=True)["lstart"] == info_b0["lstart"]
                        assert invoke_json(project, env, "runtime", "inspect", "draft", "--socket", str(sock_c), "--instance", row_c["id"])["text"] == ""
                        assert ps_info(proc_c.pid, include_identity=True)["lstart"] == info_c0["lstart"]
                    finally:
                        terminate_owned_children(children)
                        children.clear()
                        if proc_a.poll() is None:
                            try:
                                probe_renderer(sock_a, WRAP_SUBSCRIBE, {"kind": "all", "action": "restore"})
                            except (OSError, RuntimeError):
                                pass

                    # 3. Clean target /exit while observer & hold are attached, sibling B survives.
                    obs_exit_trace = root / "target-exit-obs.trace"
                    hold_exit_trace = root / "target-exit-hold.trace"
                    obs_exit_trace.write_text("", encoding="utf-8")
                    hold_exit_trace.write_text("", encoding="utf-8")
                    obs_exit = subprocess.Popen(
                        [*harnctl_with_trace(obs_exit_trace), "runtime", "observe", "turn", "--socket", str(sock_a)],
                        cwd=project,
                        env=env,
                        stdin=subprocess.DEVNULL,
                        stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE,
                        text=True,
                    )
                    hold_exit = subprocess.Popen(
                        [*harnctl_with_trace(hold_exit_trace), "runtime", "intercept", "enter", "--socket", str(sock_a), "--expect", "", "--timeout-ms", "8000"],
                        cwd=project,
                        env=env,
                        stdin=subprocess.DEVNULL,
                        stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE,
                        text=True,
                    )
                    children.extend([obs_exit, hold_exit])
                    assert next_ndjson(obs_exit)["result"]["query_active"] is False
                    assert next_ndjson(hold_exit)["result"] == {"event": "armed"}

                    os.write(master_a, b"/exit\r")
                    assert proc_a.wait(timeout=8) == 0
                    assert obs_exit.wait(timeout=5) != 0
                    obs_rec = json.loads(obs_exit_trace.read_text(encoding="utf-8").strip())
                    assert obs_rec["binding"] == "turn.observe" and obs_rec["outcome"] == "unknown", obs_rec
                    hold_rc = hold_exit.wait(timeout=5)
                    hold_rec = json.loads(hold_exit_trace.read_text(encoding="utf-8").strip())
                    assert hold_rec["binding"] == "prompt.hold" and hold_rec["outcome"] in ("streamed", "unknown"), (hold_rc, hold_rec)
                    terminate_owned_children(children)
                    children.clear()

                    verify_leftover_socket(project, env, sock_a)

                    # Siblings B and C survive Target A's exit, then exit cleanly on /exit.
                    disc_after_a = invoke_json(project, env, "registry", "session", "discover", "--project", str(project), "--socket", str(sock_c))
                    assert {s["pid"] for s in disc_after_a["sessions"]} == {proc_b.pid, proc_c.pid}, disc_after_a
                    assert invoke_json(project, env, "runtime", "inspect", "draft", "--socket", str(sock_c), "--instance", row_c["id"])["text"] == ""
                    os.write(master_b, b"/exit\r")
                    os.write(master_c, b"/exit\r")
                    assert proc_b.wait(timeout=8) == 0
                    assert proc_c.wait(timeout=8) == 0

            # 4. Target SIGTERM, SIGKILL, and PTY disconnect -> observer failure receipts & leftover socket non-reuse.
            for mode in ("sigterm", "sigkill", "disconnect"):
                sock_m = root / f"target-{mode}.sock"
                with managed_tui(project, env, sock=sock_m) as (proc_m, master_m, _, close_master_m):
                    obs_m_trace = root / f"obs-{mode}.trace"
                    obs_m_trace.write_text("", encoding="utf-8")
                    obs_m = subprocess.Popen(
                        [*harnctl_with_trace(obs_m_trace), "runtime", "observe", "turn", "--socket", str(sock_m)],
                        cwd=project,
                        env=env,
                        stdin=subprocess.DEVNULL,
                        stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE,
                        text=True,
                    )
                    children.append(obs_m)
                    assert next_ndjson(obs_m)["result"]["query_active"] is False

                    hold_m = None
                    hold_m_trace = root / f"hold-{mode}.trace"
                    if mode == "sigkill":
                        hold_m_trace.write_text("", encoding="utf-8")
                        hold_m = subprocess.Popen(
                            [*harnctl_with_trace(hold_m_trace), "runtime", "intercept", "backspace", "--socket", str(sock_m), "--expect", "", "--timeout-ms", "8000"],
                            cwd=project,
                            env=env,
                            stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE,
                            text=True,
                        )
                        children.append(hold_m)
                        assert next_ndjson(hold_m)["result"] == {"event": "armed"}

                    if mode == "sigterm":
                        os.kill(proc_m.pid, signal.SIGTERM)
                        assert proc_m.wait(timeout=8) in (-signal.SIGTERM, 143)
                    elif mode == "sigkill":
                        os.kill(proc_m.pid, signal.SIGKILL)
                        assert proc_m.wait(timeout=8) == -signal.SIGKILL
                    else:
                        close_master_m()
                        assert proc_m.wait(timeout=8) in (0, 129, -signal.SIGHUP)

                    assert obs_m.wait(timeout=5) != 0
                    obs_m_rec = json.loads(obs_m_trace.read_text(encoding="utf-8").strip())
                    assert obs_m_rec["binding"] == "turn.observe" and obs_m_rec["outcome"] == "unknown", obs_m_rec
                    if hold_m is not None:
                        assert hold_m.wait(timeout=5) != 0
                        hold_m_rec = json.loads(hold_m_trace.read_text(encoding="utf-8").strip())
                        assert hold_m_rec["binding"] == "prompt.hold.backspace" and hold_m_rec["outcome"] == "unknown", hold_m_rec
                    terminate_owned_children(children)
                    children.clear()

                verify_leftover_socket(project, env, sock_m)

            # 5. Registry has no live sessions left; subsequent ordinary & fresh instrumented launches succeed cleanly.
            disc_empty = invoke_json(project, env, "registry", "session", "discover", "--project", str(project))
            assert disc_empty["sessions"] == [], disc_empty

            with managed_tui(project, env, sock=None) as (proc_ord, master_ord, _, _):
                req_ord = srv.snapshot_len()
                os.write(master_ord, b"subsequent-ordinary-launch\r")
                deadline = time.monotonic() + 8.0
                while time.monotonic() < deadline:
                    if any("subsequent-ordinary-launch" in json.dumps(r.get("messages", [])) for r in srv.since(req_ord)):
                        break
                    time.sleep(0.05)
                assert any("subsequent-ordinary-launch" in json.dumps(r.get("messages", [])) for r in srv.since(req_ord))
                os.write(master_ord, b"/exit\r")
                assert proc_ord.wait(timeout=8) == 0

            fresh_sock = root / "fresh.sock"
            with managed_tui(project, env, sock=fresh_sock) as (proc_f, master_f, _, _):
                assert invoke_json(project, env, "runtime", "inspect", "draft", "--socket", str(fresh_sock))["text"] == ""
                assert invoke_json(project, env, "runtime", "inspect", "turn.active", "--socket", str(fresh_sock))["active"] is False
                for subcmd, extra in (
                    ("enter", ["--expect", "", "--timeout-ms", "80"]),
                    ("backspace", ["--expect", "", "--timeout-ms", "80"]),
                ):
                    prev_n = len(read_trace_lines(trace_file))
                    res = invoke(
                        project,
                        env,
                        "runtime",
                        "intercept",
                        subcmd,
                        "--socket",
                        str(fresh_sock),
                        *extra,
                        cmd_prefix=harnctl_with_trace(trace_file),
                    )
                    assert [json.loads(l)["result"]["event"] for l in res.stdout.splitlines()] == ["armed", "expired"]
                    binding = "prompt.hold" if subcmd == "enter" else "prompt.hold.backspace"
                    assert_new_receipt(trace_file, prev_n, binding, "streamed")
                os.write(master_f, b"/exit\r")
                assert proc_f.wait(timeout=8) == 0
    finally:
        signal.alarm(0)


run_check()
