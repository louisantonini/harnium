"""Disposable Claude 2.1.332 macOS PTY integration test for live queue observation."""
import base64
import errno
import fcntl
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
from http.server import ThreadingHTTPServer

sys.dont_write_bytecode = True
from fixture import Messages, harnctl, requests

entered = threading.Event()
release = threading.Event()


class ControlledResponse(Messages):
    def do_POST(self):
        entered.set()
        if release.wait(timeout=15):
            super().do_POST()


class InspectorProbe:
    """Minimal RFC 6455 Unix-socket CDP client used only to verify subscribe/unsubscribe lifecycle."""

    def __init__(self, sock_path: Path):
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
        self.cid = (os.getpid() % 100_000) + 50_000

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
        buf = bytearray()
        while len(buf) < n:
            chunk = self.sock.recv(n - len(buf))
            if not chunk:
                raise EOFError("inspector disconnected")
            buf.extend(chunk)
        return bytes(buf)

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

    def renderer(self) -> str:
        listener = self.call(
            "Runtime.evaluate",
            {"expression": "process.stdin.listeners('readable').find(f=>f.name==='handleReadable')"},
        )
        terminal = self._bound_this(listener["result"]["objectId"])
        on_input = self.call(
            "Runtime.callFunctionOn",
            {"objectId": terminal, "functionDeclaration": "function(){return this.host.onInput}"},
        )
        return self._bound_this(on_input["result"]["objectId"])

    def eval_on_renderer(self, fn: str, arg=None):
        renderer = self.renderer()
        params = {
            "objectId": renderer,
            "functionDeclaration": fn,
            "returnByValue": True,
        }
        if arg is not None:
            params["arguments"] = [{"value": arg}]
        res = self.call("Runtime.callFunctionOn", params)
        return res["result"].get("value")

    def close(self) -> None:
        self.sock.close()


WRAP_QUEUE_SUBSCRIBE = """function(action) {
    const stack = [this.container.current];
    let mq = null;
    let steps = 0;
    while (stack.length && ++steps <= 10000) {
        const node = stack.pop();
        if (!node) continue;
        stack.push(node.sibling);
        const p = node.memoizedProps;
        if (p && typeof p === "object" && p.messageQueue?.getCommandQueueSnapshot) {
            mq = p.messageQueue;
            break;
        }
        stack.push(node.child);
    }
    if (!mq) return {error: "missing messageQueue"};
    if (action === "install") {
        if (!mq.__harnctlTestStats) {
            const orig = mq.subscribe;
            const stats = {subscribes: 0, unsubscribes: 0, active: 0, orig};
            mq.subscribe = function(fn) {
                const tracked = typeof fn === "function" && String(fn).includes("invalid queue snapshot");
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
            mq.__harnctlTestStats = stats;
        }
        const s = mq.__harnctlTestStats;
        return {subscribes: s.subscribes, unsubscribes: s.unsubscribes, active: s.active};
    }
    if (action === "read") {
        const s = mq.__harnctlTestStats;
        return {subscribes: s.subscribes, unsubscribes: s.unsubscribes, active: s.active};
    }
    if (action === "restore") {
        const s = mq.__harnctlTestStats;
        if (s) {
            mq.subscribe = s.orig;
            delete mq.__harnctlTestStats;
        }
        return {restored: true};
    }
    return {error: "unknown action"};
}"""


def run_test(home: Path, port: int) -> None:
    config = home / ".claude"
    config.mkdir()
    sock = home / "observe.sock"

    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        TMPDIR=str(home),
        CLAUDE_CONFIG_DIR=str(config),
        ANTHROPIC_AUTH_TOKEN="local-test",
        ANTHROPIC_BASE_URL=f"http://127.0.0.1:{port}",
        DISABLE_AUTOUPDATER="1",
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
        TERM="xterm-256color",
    )

    def invoke(*args, timeout: float = 10.0) -> subprocess.CompletedProcess:
        return subprocess.run(
            [*harnctl, *args],
            cwd=home,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=timeout,
            text=True,
        )

    caps_proc = invoke("capabilities", timeout=20.0)
    assert caps_proc.returncode == 0, (caps_proc.returncode, caps_proc.stderr, caps_proc.stdout[:300])
    caps = json.loads(caps_proc.stdout)["result"]

    assert caps["version_match"], caps["installed_version"]
    q_cap = caps["reference"]["queue.observe"]
    assert q_cap["implemented"] is True, q_cap
    assert q_cap["verified"] is True, q_cap
    assert q_cap["available"] is None, q_cap
    assert q_cap["implementations"][0]["observation"] == "subscription", q_cap

    # Negative cases before launch
    assert invoke("observe", "queue").returncode != 0
    assert invoke("observe", "queue", "--socket", str(sock)).returncode != 0
    assert invoke("observe", "queue", "--socket", str(sock), "--limit", "0").returncode != 0
    assert invoke("observe", "queue", "--socket", str(sock), "--limit", "bad").returncode != 0

    (config / ".claude.json").write_text(json.dumps(dict(
        hasCompletedOnboarding=True,
        theme="dark",
        lastOnboardingVersion=caps["installed_version"],
        projects={str(home): dict(hasTrustDialogAccepted=True)},
    )))

    master, slave = pty.openpty()
    output = bytearray()
    streams = []
    proc = None
    probe = None
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
        proc = subprocess.Popen(
            [*harnctl, "launch", "--inspect-socket", str(sock)],
            cwd=home,
            env=env,
            stdin=slave,
            stdout=slave,
            stderr=slave,
            start_new_session=True,
        )
        os.close(slave)
        slave = -1

        def drain(duration: float = 0.05) -> None:
            end = time.monotonic() + duration
            while True:
                remaining = end - time.monotonic()
                timeout = max(0.0, min(remaining, 0.05))
                if not select.select([master], [], [], timeout)[0]:
                    if time.monotonic() >= end:
                        break
                    continue
                try:
                    chunk = os.read(master, 8192)
                except OSError as exc:
                    if exc.errno == errno.EIO:
                        break
                    raise
                if not chunk:
                    break
                output.extend(chunk)
                if len(output) > 262144:
                    del output[:-131072]

        def expect_draft(text: str, cursor: int, timeout: float = 5.0) -> None:
            deadline = time.monotonic() + timeout
            reply = None
            while time.monotonic() < deadline:
                drain()
                assert proc.poll() is None, output[-250:]
                reply = invoke("inspect", "draft", "--socket", str(sock), timeout=5)
                if reply.returncode == 0:
                    state = json.loads(reply.stdout)["result"]
                    if state == {"text": text, "cursor_offset": cursor}:
                        return
            raise AssertionError((text, cursor, reply.stderr if reply else None, reply.stdout if reply else None))

        expect_draft("", 0, timeout=12)

        instances = json.loads(invoke("instances", "--all").stdout)["result"]
        instance, = [item["id"] for item in instances if item.get("pid") == proc.pid]
        target = ["--instance", instance, "--socket", str(sock)]

        connected = json.loads(invoke("capabilities", *target).stdout)["result"]
        assert connected["instance_id"] == instance
        assert connected["reference"]["queue.observe"]["available"] is True

        # Live negative cases
        assert invoke("observe", "queue", "--socket", str(sock), "--instance", "unknown").returncode != 0
        assert invoke("observe", "queue", *target, "--limit", "0").returncode != 0

        def read(operation: str):
            result = invoke("inspect", operation, *target)
            assert result.returncode == 0, (operation, result.stderr)
            return json.loads(result.stdout)["result"]

        def stream(*command):
            client = subprocess.Popen(
                [*harnctl, *command, *target],
                cwd=home,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            streams.append(client)
            return client

        def next_record(client, timeout: float = 6.0):
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                drain(0.02)
                if select.select([client.stdout], [], [], 0.05)[0]:
                    line = client.stdout.readline()
                    assert line, client.communicate(timeout=2)
                    return json.loads(line)
            raise AssertionError(f"no event within {timeout}s")

        # Instrument messageQueue.subscribe in this disposable instance to verify real callbacks & lease cleanup.
        probe = InspectorProbe(sock)
        assert probe.eval_on_renderer(WRAP_QUEUE_SUBSCRIBE, "install") == {
            "subscribes": 0,
            "unsubscribes": 0,
            "active": 0,
        }

        # 1. Two concurrent clients receive initial snapshot, heartbeat cleanly, observe nonempty queue and drain.
        watch_a = stream("observe", "queue", "--limit", "3")
        watch_b = stream("observe", "queue", "--limit", "3")

        expected_meta = {
            "capability": "queue.observe",
            "implementation": "inspector",
            "outcome": "observed",
        }
        rec_a0 = next_record(watch_a)
        rec_b0 = next_record(watch_b)
        assert rec_a0["meta"] == expected_meta and rec_a0["result"] == {"event": "snapshot", "messages": []}, rec_a0
        assert rec_b0["meta"] == expected_meta and rec_b0["result"] == {"event": "snapshot", "messages": []}, rec_b0

        stats = probe.eval_on_renderer(WRAP_QUEUE_SUBSCRIBE, "read")
        assert stats == {"subscribes": 2, "unsubscribes": 0, "active": 2}, stats

        # Exercise heartbeat renewal (>750ms) without emitting spurious duplicate events.
        drain(1.05)
        assert not select.select([watch_a.stdout], [], [], 0)[0], "unexpected duplicate event on idle queue"
        assert not select.select([watch_b.stdout], [], [], 0)[0], "unexpected duplicate event on idle queue"

        # Submit a blocking turn so we can enqueue a follow-up message.
        sent = invoke("send", *target, "--text", "queue-first-probe")
        assert sent.returncode == 0 and json.loads(sent.stdout)["result"]["accepted"], sent.stderr
        deadline = time.monotonic() + 8
        while not entered.is_set() and time.monotonic() < deadline:
            drain()
        assert entered.is_set(), "first turn did not reach mock endpoint"
        assert read("turn.status") == {"query_active": True, "loading": True}

        # Queue a second message while the first turn is active.
        os.write(master, b"queue-second-probe")
        expect_draft("queue-second-probe", len("queue-second-probe"))
        os.write(master, b"\x18")
        drain(0.1)
        os.write(master, b"\r")
        expect_draft("", 0)

        nonempty = {"event": "change", "messages": [{"text": "queue-second-probe", "wait": True}]}
        rec_a1 = next_record(watch_a)
        rec_b1 = next_record(watch_b)
        assert rec_a1["meta"] == expected_meta and rec_a1["result"] == nonempty, rec_a1
        assert rec_b1["meta"] == expected_meta and rec_b1["result"] == nonempty, rec_b1

        # Release the blocking turn so Claude drains the queued message.
        release.set()
        drained = {"event": "change", "messages": []}
        rec_a2 = next_record(watch_a, timeout=10.0)
        rec_b2 = next_record(watch_b, timeout=10.0)
        assert rec_a2["meta"] == expected_meta and rec_a2["result"] == drained, rec_a2
        assert rec_b2["meta"] == expected_meta and rec_b2["result"] == drained, rec_b2

        assert watch_a.wait(timeout=4) == 0, watch_a.stderr.read()
        assert watch_b.wait(timeout=4) == 0, watch_b.stderr.read()

        # Both clients exited cleanly via --limit and called close() -> unsubscribe().
        stats = probe.eval_on_renderer(WRAP_QUEUE_SUBSCRIBE, "read")
        assert stats == {"subscribes": 2, "unsubscribes": 2, "active": 0}, stats

        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            drain(0.1)
            if len(requests) >= 2 and read("turn.status") == {"query_active": False, "loading": False}:
                break
        assert len(requests) == 2, len(requests)
        assert "queue-first-probe" in json.dumps(requests[0]["messages"])
        assert "queue-second-probe" in json.dumps(requests[1]["messages"])

        # 2. Abrupt client kill (SIGKILL) must release subscription via lease timeout (~3s).
        doomed = stream("observe", "queue")
        rec_d0 = next_record(doomed)
        assert rec_d0["result"] == {"event": "snapshot", "messages": []}, rec_d0
        stats = probe.eval_on_renderer(WRAP_QUEUE_SUBSCRIBE, "read")
        assert stats == {"subscribes": 3, "unsubscribes": 2, "active": 1}, stats

        doomed.kill()
        doomed.wait(timeout=3)

        deadline = time.monotonic() + 6.0
        while time.monotonic() < deadline:
            drain(0.1)
            stats = probe.eval_on_renderer(WRAP_QUEUE_SUBSCRIBE, "read")
            if stats["active"] == 0:
                break
        assert stats == {"subscribes": 3, "unsubscribes": 3, "active": 0}, stats

        # Subsequent observation still works cleanly after lease expiry.
        after = invoke("observe", "queue", *target, "--limit", "1")
        assert after.returncode == 0, after.stderr
        lines = [json.loads(line) for line in after.stdout.splitlines()]
        assert len(lines) == 1 and lines[0]["result"] == {"event": "snapshot", "messages": []}, lines
        stats = probe.eval_on_renderer(WRAP_QUEUE_SUBSCRIBE, "read")
        assert stats == {"subscribes": 4, "unsubscribes": 4, "active": 0}, stats

        probe.eval_on_renderer(WRAP_QUEUE_SUBSCRIBE, "restore")
        print("Live queue observation (concurrent clients, nonempty queue, drain, lease cleanup) verified.")
    finally:
        release.set()
        if probe is not None:
            try:
                probe.close()
            except Exception:
                pass
        for client in streams:
            if client.poll() is None:
                client.kill()
                client.wait(timeout=3)
        if slave != -1:
            os.close(slave)
        if proc is not None and proc.poll() is None:
            os.killpg(proc.pid, signal.SIGTERM)
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait(timeout=3)
        os.close(master)

    # Negative case after process exit
    assert invoke("observe", "queue", "--socket", str(sock)).returncode != 0


with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-") as tmp, ThreadingHTTPServer(
    ("127.0.0.1", 0), ControlledResponse
) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        run_test(Path(tmp).resolve(), server.server_port)
    finally:
        release.set()
        server.shutdown()
