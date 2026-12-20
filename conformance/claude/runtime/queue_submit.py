"""Disposable Claude macOS PTY integration test for guarded queue submission while busy."""

MEMBERS = ['prompt.queue']

import errno
import fcntl
import json
import os
from pathlib import Path
import pty
import select
import signal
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

entered_first = threading.Event()
release_first = threading.Event()
entered_second = threading.Event()
release_second = threading.Event()


class ControlledQueueAPI(Messages):
    def do_POST(self):
        length = int(self.headers["Content-Length"])
        raw = self.rfile.read(length)
        body = json.loads(raw)
        msgs = json.dumps(body.get("messages", []))
        if "busy-turn-1" in msgs and "user-queued-first" not in msgs:
            entered_first.set()
            if not release_first.wait(timeout=15):
                return
        elif "busy-turn-2" in msgs and "default-zero-queued" not in msgs:
            entered_second.set()
            if not release_second.wait(timeout=15):
                return

        requests.append(body)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        def event(kind, **fields):
            data = json.dumps(dict(type=kind, **fields))
            self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())
            self.wfile.flush()

        event(
            "message_start",
            message=dict(
                id="msg_queue_test",
                type="message",
                role="assistant",
                model=body["model"],
                content=[],
                usage=dict(input_tokens=8, output_tokens=0),
            ),
        )
        event("content_block_start", index=0, content_block=dict(type="text", text=""))
        event("content_block_delta", index=0, delta=dict(type="text_delta", text="local-ok"))
        event("content_block_stop", index=0)
        event(
            "message_delta",
            delta=dict(stop_reason="end_turn", stop_sequence=None),
            usage=dict(output_tokens=1),
        )
        event("message_stop")


def run_test(home: Path, port: int) -> None:
    config = home / ".claude"
    config.mkdir()
    sock = home / "queue.sock"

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
    cap = caps["interfaces"]["runtime"]["prompt.queue"]
    assert cap["implemented"] is True, cap
    assert cap["available"] is None, cap
    assert cap["command"] == "runtime queue submit", cap
    assert cap["contract"]["effect"] == "queue", cap

    # Negative CLI checks before launch.
    assert invoke("runtime", "queue", "submit").returncode != 0
    assert invoke("runtime", "queue", "submit", "--socket", str(sock), "--text", "early").returncode != 0
    assert invoke("runtime", "queue", "submit", "--socket", str(sock), "--text", "early", "--expect-queue-length", "-1").returncode != 0
    assert invoke("runtime", "queue", "submit", "--socket", str(sock), "--text", "early", "--expect-queue-length", "bad").returncode != 0

    (config / ".claude.json").write_text(
        json.dumps(
            dict(
                hasCompletedOnboarding=True,
                theme="dark",
                lastOnboardingVersion=caps["installed_version"],
                projects={str(home): dict(hasTrustDialogAccepted=True)},
            )
        )
    )

    master, slave = pty.openpty()
    output = bytearray()
    proc = None
    stop_drain = threading.Event()
    drainer = None
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
        proc = subprocess.Popen(
            [*harnctl, "cli", "launch", "--inspect-socket", str(sock)],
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

        def read(operation: str):
            result = invoke("runtime", "inspect", operation, "--socket", str(sock))
            assert result.returncode == 0, (operation, result.stderr)
            record = json.loads(result.stdout)
            assert record["meta"] == {
                "harness": "claude", "namespace": "runtime", "binding": operation,
                "implementation": "inspector",
                "outcome": "observed",
            }
            return record["result"]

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
            raise AssertionError((text, cursor, getattr(reply, "stderr", None), getattr(reply, "stdout", None)))

        expect_draft("", 0, timeout=12)

        instances = json.loads(invoke("registry", "session", "discover").stdout)["result"]["sessions"]
        (instance,) = [item["id"] for item in instances if item.get("pid") == proc.pid]
        target = ["--instance", instance, "--socket", str(sock)]

        connected = json.loads(invoke("bindings", *target).stdout)["result"]
        assert connected["interfaces"]["runtime"]["prompt.queue"]["available"] is True

        idle = {"query_active": False, "loading": False}
        assert read("turn.status") == idle
        assert read("queue") == {"messages": []}

        # Reject queue submit while idle (never accidentally dispatches).
        idle_rej = invoke("runtime", "queue", "submit", *target, "--text", "too-early")
        assert idle_rej.returncode != 0 and "requires busy chat" in idle_rej.stderr, (idle_rej.returncode, idle_rej.stderr)
        for rejected in ("", "   ", "/exit", "!ls"):
            assert invoke("runtime", "queue", "submit", *target, "--text", rejected).returncode != 0
        expect_draft("", 0)
        assert read("queue") == {"messages": []}
        assert not entered_first.is_set() and len(requests) == 0

        # Dispatch turn 1 via `send` and confirm `dispatched` outcome.
        sent = invoke("runtime", "send", *target, "--text", "busy-turn-1")
        assert sent.returncode == 0, (sent.stderr, sent.stdout)
        assert json.loads(sent.stdout) == {
            "meta": {"harness": "claude", "namespace": "runtime", "binding": "prompt.submit", "implementation": "inspector", "outcome": "dispatched"},
            "result": {"accepted": True},
        }
        deadline = time.monotonic() + 6
        while not entered_first.is_set() and time.monotonic() < deadline:
            drain()
        assert entered_first.is_set()
        assert read("turn.status") == {"query_active": True, "loading": True}
        # `send` still rejects while busy.
        assert invoke("runtime", "send", *target, "--text", "still-busy").returncode != 0

        # Never overwrite or remove existing user draft input while busy.
        os.write(master, b"user-queued-first")
        expect_draft("user-queued-first", 17)
        draft_rej = invoke("runtime", "queue", "submit", *target, "--text", "do-not-overwrite")
        assert draft_rej.returncode != 0 and "empty draft" in draft_rej.stderr, (draft_rej.returncode, draft_rej.stderr)
        expect_draft("user-queued-first", 17)
        assert read("queue") == {"messages": []}

        # User queues their own input via native Ctrl+X Enter.
        os.write(master, b"\x18")
        drain(0.1)
        os.write(master, b"\r")
        expect_draft("", 0)
        assert read("queue") == {"messages": [{"text": "user-queued-first", "wait": True}]}

        # Exact queue length guard rejects mismatched lengths without modifying queue.
        len_default_rej = invoke("runtime", "queue", "submit", *target, "--text", "wrong-len-0")
        assert len_default_rej.returncode != 0 and "queue length mismatch" in len_default_rej.stderr, (
            len_default_rej.returncode,
            len_default_rej.stderr,
        )
        len_high_rej = invoke("runtime", "queue", "submit", *target, "--text", "wrong-len-2", "--expect-queue-length", "2")
        assert len_high_rej.returncode != 0 and "queue length mismatch" in len_high_rej.stderr, (
            len_high_rej.returncode,
            len_high_rej.stderr,
        )
        assert read("queue") == {"messages": [{"text": "user-queued-first", "wait": True}]}
        expect_draft("", 0)

        # Guarded queue submit appends after existing user input without reordering or removing it.
        second_text = "queued-second 🎨"
        q2 = invoke("runtime", "queue", "submit", *target, "--text", second_text, "--expect-queue-length", "1")
        assert q2.returncode == 0, (q2.stderr, q2.stdout)
        assert json.loads(q2.stdout) == {
            "meta": {"harness": "claude", "namespace": "runtime", "binding": "prompt.queue", "implementation": "inspector", "outcome": "queued"},
            "result": {"accepted": True, "delivery": "queued", "wait": True, "queue_length": 2},
        }
        expect_draft("", 0)
        assert read("queue") == {
            "messages": [
                {"text": "user-queued-first", "wait": True},
                {"text": second_text, "wait": True},
            ]
        }

        # Padded text is trimmed by Claude and still confirmed cleanly as queued.
        q3 = invoke("runtime", "queue", "submit", *target, "--text", "  queued-third  ", "--expect-queue-length", "2")
        assert q3.returncode == 0, (q3.stderr, q3.stdout)
        assert json.loads(q3.stdout) == {
            "meta": {"harness": "claude", "namespace": "runtime", "binding": "prompt.queue", "implementation": "inspector", "outcome": "queued"},
            "result": {"accepted": True, "delivery": "queued", "wait": True, "queue_length": 3},
        }
        expect_draft("", 0)
        assert read("queue") == {
            "messages": [
                {"text": "user-queued-first", "wait": True},
                {"text": second_text, "wait": True},
                {"text": "queued-third", "wait": True},
            ]
        }

        # Release turn 1 and confirm Claude drains all 3 queued messages in exact order.
        release_first.set()
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            drain(0.1)
            if len(requests) >= 2 and read("turn.status") == idle and read("queue") == {"messages": []}:
                break
        assert len(requests) == 2, len(requests)
        assert "busy-turn-1" in json.dumps(requests[0]["messages"])
        second_req = json.dumps(requests[1]["messages"], ensure_ascii=False)
        i1 = second_req.index("user-queued-first")
        i2 = second_req.index(second_text)
        i3 = second_req.index("queued-third")
        assert i1 < i2 < i3, (i1, i2, i3, second_req)
        assert read("queue") == {"messages": []}
        assert read("turn.status") == idle

        # Verify idle rejection again and default --expect-queue-length (0) on a second busy turn.
        assert invoke("runtime", "queue", "submit", *target, "--text", "idle-again").returncode != 0

        sent2 = invoke("runtime", "send", *target, "--text", "busy-turn-2")
        assert sent2.returncode == 0 and json.loads(sent2.stdout)["meta"]["outcome"] == "dispatched", sent2.stderr
        deadline = time.monotonic() + 6
        while not entered_second.is_set() and time.monotonic() < deadline:
            drain()
        assert entered_second.is_set()

        q_default = invoke("runtime", "queue", "submit", *target, "--text", "default-zero-queued")
        assert q_default.returncode == 0, (q_default.stderr, q_default.stdout)
        assert json.loads(q_default.stdout) == {
            "meta": {"harness": "claude", "namespace": "runtime", "binding": "prompt.queue", "implementation": "inspector", "outcome": "queued"},
            "result": {"accepted": True, "delivery": "queued", "wait": True, "queue_length": 1},
        }
        assert read("queue") == {"messages": [{"text": "default-zero-queued", "wait": True}]}

        # Pasted attachments block queue submit while busy and leave both draft and queue untouched.
        pasted = "\n".join(f"line-{i}-payload" for i in range(12))
        os.write(master, b"\x1b[200~" + pasted.encode() + b"\x1b[201~")
        deadline = time.monotonic() + 5
        attached = None
        while time.monotonic() < deadline:
            drain()
            snap = read("draft")
            if snap["text"]:
                attached = snap
                break
        assert attached is not None and attached["text"], "expected pasted attachment in draft"
        att_rej = invoke("runtime", "queue", "submit", *target, "--text", "blocked-by-paste", "--expect-queue-length", "1")
        assert att_rej.returncode != 0 and "attachments" in att_rej.stderr, (att_rej.returncode, att_rej.stderr)
        expect_draft(attached["text"], attached["cursor_offset"])
        assert read("queue") == {"messages": [{"text": "default-zero-queued", "wait": True}]}

        release_second.set()
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            drain(0.1)
            if len(requests) >= 4 and read("turn.status") == idle and read("queue") == {"messages": []}:
                break
        assert len(requests) == 4, len(requests)
        assert "default-zero-queued" in json.dumps(requests[3]["messages"])
        print("Guarded busy queue submission, exact state guards, and drain ordering verified.")

    finally:
        release_first.set()
        release_second.set()
        stop_drain.set()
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
        if drainer is not None:
            drainer.join(timeout=2)
    assert invoke("runtime", "queue", "submit", "--socket", str(sock), "--text", "after-exit").returncode != 0


with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-") as tmp, ThreadingHTTPServer(
    ("127.0.0.1", 0), ControlledQueueAPI
) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        run_test(Path(tmp).resolve(), server.server_port)
    finally:
        release_first.set()
        release_second.set()
        server.shutdown()
