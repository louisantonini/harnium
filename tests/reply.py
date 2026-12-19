"""Disposable Claude 2.1.332 macOS PTY integration test for live reply inspection."""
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
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.dont_write_bytecode = True
from fixture import binary, harnctl

t1_entered = threading.Event()
t1_send_partial = threading.Event()
t1_partial_sent = threading.Event()
t1_finish = threading.Event()

t2_entered = threading.Event()
t2_send_tool = threading.Event()
t2_followup_entered = threading.Event()
t2_send_final_partial = threading.Event()
t2_final_partial_sent = threading.Event()
t2_finish = threading.Event()

probe_file = [None]
request_count = [0]


class ReplyMessages(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def _event(self, kind: str, **fields) -> None:
        data = json.dumps(dict(type=kind, **fields))
        self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())
        self.wfile.flush()

    def do_POST(self) -> None:
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        request_count[0] += 1
        n = request_count[0]
        model = body["model"]

        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        if n == 1:
            t1_entered.set()
            if not t1_send_partial.wait(timeout=15):
                return
            self._event(
                "message_start",
                message=dict(
                    id="msg_reply_1",
                    type="message",
                    role="assistant",
                    model=model,
                    content=[],
                    usage=dict(input_tokens=10, output_tokens=0),
                ),
            )
            self._event("content_block_start", index=0, content_block=dict(type="text", text=""))
            self._event(
                "content_block_delta",
                index=0,
                delta=dict(type="text_delta", text="First partial "),
            )
            t1_partial_sent.set()
            if not t1_finish.wait(timeout=15):
                return
            self._event(
                "content_block_delta",
                index=0,
                delta=dict(type="text_delta", text="chunk"),
            )
            self._event("content_block_stop", index=0)
            self._event("content_block_start", index=1, content_block=dict(type="text", text=""))
            self._event(
                "content_block_delta",
                index=1,
                delta=dict(type="text_delta", text="Second paragraph"),
            )
            self._event("content_block_stop", index=1)
            self._event(
                "message_delta",
                delta=dict(stop_reason="end_turn", stop_sequence=None),
                usage=dict(output_tokens=6),
            )
            self._event("message_stop")
            return

        if n == 2:
            t2_entered.set()
            if not t2_send_tool.wait(timeout=15):
                return
            self._event(
                "message_start",
                message=dict(
                    id="msg_reply_2a",
                    type="message",
                    role="assistant",
                    model=model,
                    content=[],
                    usage=dict(input_tokens=12, output_tokens=0),
                ),
            )
            self._event("content_block_start", index=0, content_block=dict(type="text", text=""))
            self._event(
                "content_block_delta",
                index=0,
                delta=dict(type="text_delta", text="Reading local file..."),
            )
            self._event("content_block_stop", index=0)
            self._event(
                "content_block_start",
                index=1,
                content_block=dict(type="tool_use", id="toolu_reply_read", name="Read", input={}),
            )
            payload = json.dumps({"file_path": probe_file[0]})
            self._event(
                "content_block_delta",
                index=1,
                delta=dict(type="input_json_delta", partial_json=payload),
            )
            self._event("content_block_stop", index=1)
            self._event(
                "message_delta",
                delta=dict(stop_reason="tool_use", stop_sequence=None),
                usage=dict(output_tokens=12),
            )
            self._event("message_stop")
            return

        t2_followup_entered.set()
        if not t2_send_final_partial.wait(timeout=15):
            return
        self._event(
            "message_start",
            message=dict(
                id="msg_reply_2b",
                type="message",
                role="assistant",
                model=model,
                content=[],
                usage=dict(input_tokens=16, output_tokens=0),
            ),
        )
        self._event("content_block_start", index=0, content_block=dict(type="text", text=""))
        self._event(
            "content_block_delta",
            index=0,
            delta=dict(type="text_delta", text="Final "),
        )
        t2_final_partial_sent.set()
        if not t2_finish.wait(timeout=15):
            return
        self._event(
            "content_block_delta",
            index=0,
            delta=dict(type="text_delta", text="verified answer."),
        )
        self._event("content_block_stop", index=0)
        self._event(
            "message_delta",
            delta=dict(stop_reason="end_turn", stop_sequence=None),
            usage=dict(output_tokens=5),
        )
        self._event("message_stop")


def run_test(home: Path, port: int) -> None:
    config = home / ".claude"
    config.mkdir()
    sock = home / "reply.sock"
    sample = home / "note.txt"
    sample.write_text("reply fixture content\n")
    probe_file[0] = str(sample)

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
    reply_cap = caps["reference"]["reply"]
    assert reply_cap["implemented"] is True, reply_cap
    assert reply_cap["verified"] is True, reply_cap
    assert reply_cap["available"] is None, reply_cap
    assert reply_cap["command"] == "inspect reply", reply_cap

    # Negative cases before launch
    assert invoke("inspect", "reply").returncode != 0
    assert invoke("inspect", "reply", "--socket", str(sock)).returncode != 0
    assert invoke("inspect", "reply", "--socket", str(sock), "extra").returncode != 0

    (config / ".claude.json").write_text(json.dumps(dict(
        hasCompletedOnboarding=True,
        theme="dark",
        lastOnboardingVersion=caps["installed_version"],
        projects={str(home): dict(hasTrustDialogAccepted=True)},
    )))

    master, slave = pty.openpty()
    output = bytearray()
    proc = None
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
        proc = subprocess.Popen(
            [
                *harnctl,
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

        # Wait for composer ready
        deadline = time.monotonic() + 12
        ready = False
        while time.monotonic() < deadline:
            drain()
            assert proc.poll() is None, output[-250:]
            reply = invoke("inspect", "draft", "--socket", str(sock), timeout=5)
            if reply.returncode == 0 and json.loads(reply.stdout)["result"] == {"text": "", "cursor_offset": 0}:
                ready = True
                break
        assert ready, "Claude composer did not become ready"
        drain(0.1)

        instances = json.loads(invoke("instances", "--all").stdout)["result"]
        instance, = [item["id"] for item in instances if item.get("pid") == proc.pid]
        target = ["--instance", instance, "--socket", str(sock)]

        connected = json.loads(invoke("capabilities", *target).stdout)["result"]
        assert connected["instance_id"] == instance
        assert connected["reference"]["reply"]["available"] is True
        assert invoke("inspect", "reply", "--socket", str(sock), "--instance", "unknown").returncode != 0

        def read_reply():
            res = invoke("inspect", "reply", *target)
            assert res.returncode == 0, res.stderr
            record = json.loads(res.stdout)
            assert record["meta"] == {
                "capability": "reply",
                "implementation": "inspector",
                "outcome": "observed",
            }
            return record["result"]

        def wait_reply(predicate, timeout=8.0):
            deadline = time.monotonic() + timeout
            last = None
            while time.monotonic() < deadline:
                drain()
                last = read_reply()
                if predicate(last):
                    return last
            raise AssertionError(f"Condition not met; last reply: {last}")

        # 1. Initial absent state before any prompt
        assert read_reply() == {
            "status": "absent",
            "text": None,
            "message_id": None,
            "stop_reason": None,
            "turn_active": False,
            "turn_index": 0,
        }

        # 2. Turn 1 submitted, waiting before model emits any text -> absent, turn_active=True
        sent = invoke("send", *target, "--text", "turn-one-prompt")
        assert sent.returncode == 0 and json.loads(sent.stdout)["result"]["accepted"], sent.stderr
        deadline = time.monotonic() + 10
        while not t1_entered.is_set() and time.monotonic() < deadline:
            drain()
        assert t1_entered.is_set(), "Turn 1 request did not arrive"

        waiting_t1 = wait_reply(lambda r: r["turn_active"] is True and r["turn_index"] == 1)
        assert waiting_t1 == {
            "status": "absent",
            "text": None,
            "message_id": None,
            "stop_reason": None,
            "turn_active": True,
            "turn_index": 1,
        }, waiting_t1

        # 3. Turn 1 streaming partial text
        t1_send_partial.set()
        deadline = time.monotonic() + 10
        while not t1_partial_sent.is_set() and time.monotonic() < deadline:
            drain()
        assert t1_partial_sent.is_set(), "Turn 1 partial chunk not sent"

        partial_t1 = wait_reply(lambda r: r["status"] == "partial" and r["text"] == "First partial ")
        assert partial_t1 == {
            "status": "partial",
            "text": "First partial ",
            "message_id": "msg_reply_1",
            "stop_reason": None,
            "turn_active": True,
            "turn_index": 1,
        }, partial_t1

        # 4. Turn 1 completed (multi-block text joined)
        t1_finish.set()
        done_t1 = wait_reply(lambda r: r["status"] == "completed" and r["turn_active"] is False)
        assert done_t1 == {
            "status": "completed",
            "text": "First partial chunk\n\nSecond paragraph",
            "message_id": "msg_reply_1",
            "stop_reason": "end_turn",
            "turn_active": False,
            "turn_index": 1,
        }, done_t1

        # 5. Turn 2 submitted, waiting for model -> MUST be absent (no stale Turn 1 attribution)
        sent2 = invoke("send", *target, "--text", "turn-two-prompt")
        assert sent2.returncode == 0 and json.loads(sent2.stdout)["result"]["accepted"], sent2.stderr
        deadline = time.monotonic() + 10
        while not t2_entered.is_set() and time.monotonic() < deadline:
            drain()
        assert t2_entered.is_set(), "Turn 2 request did not arrive"

        waiting_t2 = wait_reply(lambda r: r["turn_active"] is True and r["turn_index"] == 2)
        assert waiting_t2 == {
            "status": "absent",
            "text": None,
            "message_id": None,
            "stop_reason": None,
            "turn_active": True,
            "turn_index": 2,
        }, waiting_t2

        # 6. Turn 2 intermediate text + tool_use -> partial (NOT completed) while waiting for followup
        t2_send_tool.set()
        deadline = time.monotonic() + 10
        while not t2_followup_entered.is_set() and time.monotonic() < deadline:
            drain()
        assert t2_followup_entered.is_set(), "Turn 2 followup request after Read tool did not arrive"

        mid_tool = wait_reply(
            lambda r: r["status"] == "partial" and r["message_id"] == "msg_reply_2a"
        )
        assert mid_tool == {
            "status": "partial",
            "text": "Reading local file...",
            "message_id": "msg_reply_2a",
            "stop_reason": "tool_use",
            "turn_active": True,
            "turn_index": 2,
        }, mid_tool

        # 7. Turn 2 followup streaming partial text
        t2_send_final_partial.set()
        deadline = time.monotonic() + 10
        while not t2_final_partial_sent.is_set() and time.monotonic() < deadline:
            drain()
        assert t2_final_partial_sent.is_set(), "Turn 2 final partial chunk not sent"

        partial_t2 = wait_reply(
            lambda r: r["status"] == "partial" and r["text"] == "Final "
        )
        assert partial_t2 == {
            "status": "partial",
            "text": "Final ",
            "message_id": "msg_reply_2b",
            "stop_reason": None,
            "turn_active": True,
            "turn_index": 2,
        }, partial_t2

        # 8. Turn 2 completed
        t2_finish.set()
        done_t2 = wait_reply(
            lambda r: r["status"] == "completed" and r["turn_active"] is False and r["turn_index"] == 2
        )
        assert done_t2 == {
            "status": "completed",
            "text": "Final verified answer.",
            "message_id": "msg_reply_2b",
            "stop_reason": "end_turn",
            "turn_active": False,
            "turn_index": 2,
        }, done_t2

        print("Live reply inspection (absent, partial, completed, multi-turn no-stale-attribution, tool-use) verified.")
    finally:
        for ev in (t1_send_partial, t1_finish, t2_send_tool, t2_send_final_partial, t2_finish):
            ev.set()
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
    assert invoke("inspect", "reply", "--socket", str(sock)).returncode != 0


with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-") as tmp, ThreadingHTTPServer(
    ("127.0.0.1", 0), ReplyMessages
) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        run_test(Path(tmp).resolve(), server.server_port)
    finally:
        for ev in (t1_send_partial, t1_finish, t2_send_tool, t2_send_final_partial, t2_finish):
            ev.set()
        server.shutdown()
