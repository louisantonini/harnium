"""Disposable Claude macOS PTY integration test for live queue and subagent observation."""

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
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.dont_write_bytecode = True
from verification.fixtures.claude.fixture import binary, harnctl

requests = []
entered = threading.Event()
release = threading.Event()
subagent_entered = threading.Event()
subagent_release = threading.Event()
subagent_turn_done = threading.Event()


class ObserveMessages(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def _event(self, kind: str, **fields) -> None:
        data = json.dumps(dict(type=kind, **fields))
        self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())
        self.wfile.flush()

    def do_POST(self) -> None:
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        messages_json = json.dumps(body.get("messages", []))

        is_queue_first = "queue-first-probe" in messages_json and "queue-second-probe" not in messages_json
        is_queue_req = "queue-first-probe" in messages_json or "queue-second-probe" in messages_json
        is_subagent_trigger = "observe-subagent-trigger" in messages_json and "tool_result" not in messages_json
        is_subagent_call = "observe-subagent-prompt" in messages_json and "tool_result" not in messages_json
        is_subagent_finish = "observe-subagent-done" in messages_json

        if is_queue_req:
            requests.append(body)
        if is_queue_first:
            entered.set()
            if not release.wait(timeout=15):
                return

        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        if is_subagent_trigger:
            self._event(
                "message_start",
                message=dict(
                    id="msg_obs_sub_trigger",
                    type="message",
                    role="assistant",
                    model=body["model"],
                    content=[],
                    usage=dict(input_tokens=10, output_tokens=0),
                ),
            )
            self._event(
                "content_block_start",
                index=0,
                content_block=dict(type="tool_use", id="toolu_obs_agent_1", name="Agent", input={}),
            )
            payload = json.dumps(dict(description="observe probe worker", prompt="observe-subagent-prompt"))
            self._event(
                "content_block_delta",
                index=0,
                delta=dict(type="input_json_delta", partial_json=payload),
            )
            self._event("content_block_stop", index=0)
            self._event(
                "message_delta",
                delta=dict(stop_reason="tool_use", stop_sequence=None),
                usage=dict(output_tokens=12),
            )
            self._event("message_stop")
            return

        if is_subagent_call:
            subagent_entered.set()
            subagent_release.wait(timeout=15)
            self._event(
                "message_start",
                message=dict(
                    id="msg_obs_sub_reply",
                    type="message",
                    role="assistant",
                    model=body["model"],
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
                id="msg_ok",
                type="message",
                role="assistant",
                model=body["model"],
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
            subagent_turn_done.set()


_probe_cid = 50_000


class InspectorProbe:
    """Minimal RFC 6455 Unix-socket CDP client used only to verify subscribe/unsubscribe lifecycle."""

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
        try:
            self.sock.sendall(bytes([0x88, 0x80]) + os.urandom(4))
        except OSError:
            pass
        self.sock.close()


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


WRAP_SUBSCRIBE = """function(req) {
    const stack = [this.container.current];
    let target = null;
    let steps = 0;
    while (stack.length && ++steps <= 10000) {
        const node = stack.pop();
        if (!node) continue;
        stack.push(node.sibling);
        const p = node.memoizedProps;
        if (p && typeof p === "object") {
            if (req.kind === "queue" && p.messageQueue?.getCommandQueueSnapshot) {
                target = p.messageQueue;
                break;
            }
            if (req.kind === "subagents" && "session" in p && "messageQueue" in p && typeof p.store?.getState === "function") {
                target = p.store;
                break;
            }
        }
        stack.push(node.child);
    }
    if (!target) return {error: "missing target"};
    const key = "__harnctlTestStats_" + req.kind;
    if (req.action === "install") {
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
        const s = target[key];
        return {subscribes: s.subscribes, unsubscribes: s.unsubscribes, active: s.active};
    }
    if (req.action === "restore") {
        const s = target[key];
        if (s) {
            target.subscribe = s.orig;
            delete target[key];
        }
        return {restored: true};
    }
    return {error: "unknown action"};
}"""

READ_NATIVE_STATE = """function() {
    const stack = [this.container.current];
    let mq = null, turn = null, steps = 0;
    while (stack.length && ++steps <= 10000) {
        const node = stack.pop();
        if (!node) continue;
        stack.push(node.sibling);
        const p = node.memoizedProps;
        if (p && typeof p === "object") {
            if (p.messageQueue?.getCommandQueueSnapshot) mq = p.messageQueue;
            if (p.turn?.getSnapshot && "promptMounted" in p) turn = p.turn;
        }
        stack.push(node.child);
    }
    return {
        queue: mq ? mq.getCommandQueueSnapshot().map(item => ({
            text: item.value,
            uuid: item.uuid ?? null,
            mode: item.mode ?? null,
            priority: item.priority ?? null,
            wait: typeof item.wait === "boolean" ? item.wait : null,
            agent_id: item.agentId ?? null,
            has_composer_enter: item.composerEnter !== undefined && item.composerEnter !== null,
            has_history_entry: item.historyEntry !== undefined && item.historyEntry !== null,
            has_prompt_submitted: item.promptSubmitted !== undefined && item.promptSubmitted !== null,
        })) : null,
        turn: turn ? {
            snap: {
                query_active: turn.getSnapshot().isQueryActive,
                loading: turn.getSnapshot().isLoading,
                stop_wait_pending: turn.getSnapshot().stopWaitPending,
                external_loading: turn.getSnapshot().isExternalLoading,
                submit_count: turn.getSnapshot().submitCount,
            },
            generation: turn.guard ? turn.guard.generation : null,
        } : null,
    };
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

    caps_proc = invoke("bindings", timeout=20.0)
    assert caps_proc.returncode == 0, (caps_proc.returncode, caps_proc.stderr, caps_proc.stdout[:300])
    caps = json.loads(caps_proc.stdout)["result"]

    assert caps["version_match"], caps["installed_version"]
    for op_name, subcmd in (("queue.observe", "queue"), ("subagents.observe", "subagents")):
        cap = caps["interfaces"]["runtime"][op_name]
        assert cap["implemented"] is True, cap
        assert cap["available"] is None, cap
        assert cap["implementation"]["observation"] == "subscription", cap
        # Negative cases before launch
        assert invoke("runtime", "observe", subcmd).returncode != 0
        assert invoke("runtime", "observe", subcmd, "--socket", str(sock)).returncode != 0
        assert invoke("runtime", "observe", subcmd, "--socket", str(sock), "--limit", "0").returncode != 0
        assert invoke("runtime", "observe", subcmd, "--socket", str(sock), "--limit", "bad").returncode != 0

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
    stop_drain = threading.Event()
    drainer = None
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
        proc = subprocess.Popen(
            [
                *harnctl,
                "cli",
                "launch",
                "--inspect-socket",
                str(sock),
                "--",
                "--permission-mode",
                "acceptEdits",
            ],
            cwd=home,
            env=env,
            stdin=slave,
            stdout=slave,
            stderr=slave,
            start_new_session=True,
        )
        os.close(slave)
        slave = -1

        def _drain_loop() -> None:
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
                output.extend(chunk)
                if len(output) > 262144:
                    del output[:-131072]

        drainer = threading.Thread(target=_drain_loop, daemon=True)
        drainer.start()

        def drain(duration: float = 0.05) -> None:
            time.sleep(duration)

        def expect_draft(text: str, cursor: int, timeout: float = 5.0) -> None:
            deadline = time.monotonic() + timeout
            reply = None
            while time.monotonic() < deadline:
                drain()
                assert proc.poll() is None, output[-250:]
                reply = invoke("runtime", "inspect", "draft", "--socket", str(sock), timeout=5)
                if reply.returncode == 0:
                    state = json.loads(reply.stdout)["result"]
                    if state == {"text": text, "cursor_offset": cursor}:
                        return
            raise AssertionError((text, cursor, reply.stderr if reply else None, reply.stdout if reply else None))

        expect_draft("", 0, timeout=12)

        instances = json.loads(invoke("registry", "session", "discover").stdout)["result"]["sessions"]
        instance, = [item["id"] for item in instances if item.get("pid") == proc.pid]
        target = ["--instance", instance, "--socket", str(sock)]

        connected = json.loads(invoke("bindings", *target).stdout)["result"]
        assert connected["instance_id"] == instance
        assert connected["interfaces"]["runtime"]["queue.observe"]["available"] is True
        assert connected["interfaces"]["runtime"]["subagents.observe"]["available"] is True

        # Live negative cases
        for subcmd in ("queue", "subagents"):
            assert invoke("runtime", "observe", subcmd, "--socket", str(sock), "--instance", "unknown").returncode != 0
            assert invoke("runtime", "observe", subcmd, *target, "--limit", "0").returncode != 0

        def read(operation: str):
            result = invoke("runtime", "inspect", operation, *target)
            assert result.returncode == 0, (operation, result.stderr)
            return json.loads(result.stdout)["result"]

        def stream(*command, trace: bool = True):
            prefix = harnctl if trace else [str(binary), "claude"]
            client = subprocess.Popen(
                [*prefix, *command, *target],
                cwd=home,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            streams.append(client)
            return client

        def next_record(client, timeout: float = 8.0):
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                drain(0.02)
                if client.stdout.buffer.peek(1) or select.select([client.stdout], [], [], 0.05)[0]:
                    line = client.stdout.readline()
                    assert line, client.communicate(timeout=2)
                    return json.loads(line)
            raise AssertionError(f"no event within {timeout}s")

        # Instrument messageQueue.subscribe and store.subscribe in this disposable instance.
        assert probe_renderer(
            sock, WRAP_SUBSCRIBE, {"kind": "queue", "action": "install", "marker": "invalid queue snapshot"}
        ) == {"subscribes": 0, "unsubscribes": 0, "active": 0}
        assert probe_renderer(
            sock, WRAP_SUBSCRIBE, {"kind": "subagents", "action": "install", "marker": "invalid subagent count snapshot"}
        ) == {"subscribes": 0, "unsubscribes": 0, "active": 0}

        # --- Part 1: queue.observe (concurrent clients, nonempty queue, drain, lease cleanup) ---
        watch_a = stream("runtime", "observe", "queue")
        watch_b = stream("runtime", "observe", "queue", trace=False)

        queue_meta = {
            "harness": "claude", "namespace": "runtime", "binding": "queue.observe",
            "implementation": "inspector",
            "outcome": "observed",
        }
        rec_a0 = next_record(watch_a)
        rec_b0 = next_record(watch_b)
        assert rec_a0["meta"] == queue_meta and rec_a0["result"] == {"event": "snapshot", "messages": []}, rec_a0
        assert rec_b0["meta"] == queue_meta and rec_b0["result"] == {"event": "snapshot", "messages": []}, rec_b0

        q_stats = probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": "queue", "action": "read"})
        assert q_stats == {"subscribes": 2, "unsubscribes": 0, "active": 2}, q_stats

        # Exercise heartbeat renewal (>750ms) without emitting spurious duplicate events.
        drain(1.05)
        assert not select.select([watch_a.stdout], [], [], 0)[0], "unexpected duplicate queue event"
        assert not select.select([watch_b.stdout], [], [], 0)[0], "unexpected duplicate queue event"

        sent = invoke("runtime", "send", *target, "--text", "queue-first-probe")
        assert sent.returncode == 0 and json.loads(sent.stdout)["result"]["accepted"], sent.stderr
        deadline = time.monotonic() + 8
        while not entered.is_set() and time.monotonic() < deadline:
            drain()
        assert entered.is_set(), "first turn did not reach mock endpoint"
        st_busy = read("turn.status")
        assert st_busy["query_active"] is True and st_busy["loading"] is True, st_busy
        assert st_busy["stop_wait_pending"] is False and st_busy["external_loading"] is False, st_busy
        assert isinstance(st_busy["generation"], int) and st_busy["generation"] >= 1, st_busy

        # Queue a follow-up message while the first turn is active.
        os.write(master, b"queue-second-probe")
        expect_draft("queue-second-probe", len("queue-second-probe"))
        os.write(master, b"\x18")
        drain(0.1)
        os.write(master, b"\r")
        expect_draft("", 0)

        oracle_q = probe_renderer(sock, READ_NATIVE_STATE)["queue"]
        assert len(oracle_q) == 1 and oracle_q[0]["text"] == "queue-second-probe", oracle_q

        def assert_queue_matches_oracle(ev_result, expected_event, oracle, *, exact_mutable=False):
            assert ev_result["event"] == expected_event, ev_result
            msgs = ev_result["messages"]
            assert len(msgs) == len(oracle), (msgs, oracle)
            for got, nat in zip(msgs, oracle):
                assert got["text"] == nat["text"]
                assert got["uuid"] == nat["uuid"] and isinstance(got["uuid"], str) and got["uuid"]
                assert got["mode"] == nat["mode"]
                assert got["priority"] == nat["priority"]
                assert got["wait"] is nat["wait"]
                assert got["agent_id"] == nat["agent_id"]
                assert got["has_composer_enter"] is nat["has_composer_enter"]
                assert got["has_history_entry"] is nat["has_history_entry"]
                if exact_mutable:
                    assert got["has_prompt_submitted"] is nat["has_prompt_submitted"]
                for key, present in (
                    ("composerEnter", got["has_composer_enter"]),
                    ("historyEntry", got["has_history_entry"]),
                    ("promptSubmitted", got["has_prompt_submitted"]),
                ):
                    assert (key in got["redacted_fields"]) is present, (key, got)
                assert "hooks" not in json.dumps(got) and "plugins" not in json.dumps(got)

        rec_a1 = next_record(watch_a)
        rec_b1 = next_record(watch_b)
        assert rec_a1["meta"] == queue_meta and rec_b1["meta"] == queue_meta
        assert_queue_matches_oracle(rec_a1["result"], "change", oracle_q)
        assert rec_b1["result"] == rec_a1["result"], (rec_b1, rec_a1)

        # Also check inspect queue matches the live native oracle (including async-populated fields).
        assert_queue_matches_oracle({"event": "snapshot", **read("queue")}, "snapshot", oracle_q, exact_mutable=True)

        # Release the blocking turn so Claude drains the queued message.
        # Note: Claude may emit a second change event when promptSubmitted settles before draining.
        release.set()
        drained = {"event": "change", "messages": []}
        saw_drained_a = False
        saw_drained_b = False
        for _ in range(4):
            rec_a = next_record(watch_a, timeout=10.0)
            rec_b = next_record(watch_b, timeout=10.0)
            assert rec_a["meta"] == queue_meta and rec_b["meta"] == queue_meta
            assert rec_b["result"] == rec_a["result"], (rec_b, rec_a)
            if rec_a["result"] == drained:
                saw_drained_a = saw_drained_b = True
                break
            assert_queue_matches_oracle(rec_a["result"], "change", oracle_q, exact_mutable=True)
            assert rec_a["result"] != rec_a1["result"], ("duplicate queue event emitted", rec_a)
        assert saw_drained_a and saw_drained_b

        watch_a.stdout.close()
        watch_b.stdout.close()
        assert watch_a.wait(timeout=4) == 0, watch_a.stderr.read()
        assert watch_b.wait(timeout=4) == 0, watch_b.stderr.read()

        q_stats = probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": "queue", "action": "read"})
        assert q_stats == {"subscribes": 2, "unsubscribes": 2, "active": 0}, q_stats

        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            drain(0.1)
            st_done = read("turn.status")
            if len(requests) >= 2 and not st_done["query_active"] and not st_done["loading"]:
                break
        assert len(requests) == 2, len(requests)
        assert "queue-first-probe" in json.dumps(requests[0]["messages"])
        assert "queue-second-probe" in json.dumps(requests[1]["messages"])

        # Abrupt client kill (SIGKILL) must release queue subscription via lease timeout (~3s).
        doomed_q = stream("runtime", "observe", "queue", trace=False)
        assert next_record(doomed_q)["result"] == {"event": "snapshot", "messages": []}
        q_stats = probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": "queue", "action": "read"})
        assert q_stats == {"subscribes": 3, "unsubscribes": 2, "active": 1}, q_stats

        doomed_q.kill()
        doomed_q.wait(timeout=3)

        deadline = time.monotonic() + 6.0
        while time.monotonic() < deadline:
            drain(0.1)
            q_stats = probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": "queue", "action": "read"})
            if q_stats["active"] == 0:
                break
        assert q_stats == {"subscribes": 3, "unsubscribes": 3, "active": 0}, q_stats

        after_q = invoke("runtime", "observe", "queue", *target, "--limit", "1")
        assert after_q.returncode == 0, after_q.stderr
        q_lines = [json.loads(line) for line in after_q.stdout.splitlines()]
        assert len(q_lines) == 1 and q_lines[0]["result"] == {"event": "snapshot", "messages": []}, q_lines

        # --- Part 2: subagents.observe (concurrent clients, 0 -> 1 -> 0 transitions, lease cleanup) ---
        sub_a = stream("runtime", "observe", "subagents", "--limit", "3")
        sub_b = stream("runtime", "observe", "subagents", "--limit", "3", trace=False)

        sub_meta = {
            "harness": "claude", "namespace": "runtime", "binding": "subagents.observe",
            "implementation": "inspector",
            "outcome": "observed",
        }
        s_a0 = next_record(sub_a)
        s_b0 = next_record(sub_b)
        assert s_a0["meta"] == sub_meta and s_a0["result"] == {"event": "snapshot", "running": 0}, s_a0
        assert s_b0["meta"] == sub_meta and s_b0["result"] == {"event": "snapshot", "running": 0}, s_b0

        s_stats = probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": "subagents", "action": "read"})
        assert s_stats == {"subscribes": 2, "unsubscribes": 0, "active": 2}, s_stats

        sent_sub = invoke("runtime", "send", *target, "--text", "observe-subagent-trigger")
        assert sent_sub.returncode == 0 and json.loads(sent_sub.stdout)["result"]["accepted"], sent_sub.stderr

        deadline = time.monotonic() + 10
        while not subagent_entered.is_set() and time.monotonic() < deadline:
            drain()
        assert subagent_entered.is_set(), "subagent request did not arrive"

        s_a1 = next_record(sub_a, timeout=8.0)
        s_b1 = next_record(sub_b, timeout=8.0)
        assert s_a1["meta"] == sub_meta and s_a1["result"] == {"event": "change", "running": 1}, s_a1
        assert s_b1["meta"] == sub_meta and s_b1["result"] == {"event": "change", "running": 1}, s_b1

        subagent_release.set()

        s_a2 = next_record(sub_a, timeout=10.0)
        s_b2 = next_record(sub_b, timeout=10.0)
        assert s_a2["meta"] == sub_meta and s_a2["result"] == {"event": "change", "running": 0}, s_a2
        assert s_b2["meta"] == sub_meta and s_b2["result"] == {"event": "change", "running": 0}, s_b2

        assert sub_a.wait(timeout=4) == 0, sub_a.stderr.read()
        assert sub_b.wait(timeout=4) == 0, sub_b.stderr.read()

        s_stats = probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": "subagents", "action": "read"})
        assert s_stats == {"subscribes": 2, "unsubscribes": 2, "active": 0}, s_stats

        deadline = time.monotonic() + 8
        while not subagent_turn_done.is_set() and time.monotonic() < deadline:
            drain(0.1)
        assert subagent_turn_done.is_set(), "main turn after subagent did not finish"

        # Abrupt client kill (SIGKILL) must release subagents subscription via lease timeout (~3s).
        doomed_s = stream("runtime", "observe", "subagents", trace=False)
        assert next_record(doomed_s)["result"] == {"event": "snapshot", "running": 0}
        s_stats = probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": "subagents", "action": "read"})
        assert s_stats == {"subscribes": 3, "unsubscribes": 2, "active": 1}, s_stats

        doomed_s.kill()
        doomed_s.wait(timeout=3)

        deadline = time.monotonic() + 6.0
        while time.monotonic() < deadline:
            drain(0.1)
            s_stats = probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": "subagents", "action": "read"})
            if s_stats["active"] == 0:
                break
        assert s_stats == {"subscribes": 3, "unsubscribes": 3, "active": 0}, s_stats

        probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": "queue", "action": "restore"})
        probe_renderer(sock, WRAP_SUBSCRIBE, {"kind": "subagents", "action": "restore"})
        print("Live queue and subagents observation (concurrent clients, transitions, drain, lease cleanup) verified.")
    finally:
        release.set()
        subagent_release.set()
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
        stop_drain.set()
        if drainer is not None:
            drainer.join(timeout=2)
        os.close(master)

    # Negative cases after process exit
    for subcmd in ("queue", "subagents"):
        assert invoke("runtime", "observe", subcmd, "--socket", str(sock)).returncode != 0


with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-") as tmp, ThreadingHTTPServer(
    ("127.0.0.1", 0), ObserveMessages
) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        run_test(Path(tmp).resolve(), server.server_port)
    finally:
        release.set()
        subagent_release.set()
        server.shutdown()
