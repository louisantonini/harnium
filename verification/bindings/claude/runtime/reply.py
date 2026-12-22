"""Disposable Claude macOS PTY integration test for live reply inspection."""

MEMBERS = ['reply']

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
from verification.fixtures.claude.fixture import binary, harnctl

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

t3_entered = threading.Event()
t3_partial_sent = threading.Event()
t3_release = threading.Event()

t4_entered = threading.Event()
t4_finish = threading.Event()

t5_entered = threading.Event()
t5_send_partial = threading.Event()
t5_partial_sent = threading.Event()
t5_finish = threading.Event()

probe_file = [None]


def latest_turn(messages: list) -> tuple[str, set[str]]:
    turn_msgs = []
    for msg in reversed(messages):
        if msg.get("role") == "assistant":
            break
        turn_msgs.append(msg)
    user_texts = []
    tool_results = set()
    for msg in turn_msgs:
        content = msg.get("content", "")
        if isinstance(content, str):
            user_texts.append(content)
        elif isinstance(content, list):
            for block in content:
                if not isinstance(block, dict):
                    continue
                if block.get("type") == "tool_result" and block.get("tool_use_id"):
                    tool_results.add(block["tool_use_id"])
                elif block.get("type") == "text":
                    user_texts.append(block.get("text", ""))
    return "\n".join(user_texts), tool_results


class ReplyMessages(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def _event(self, kind: str, **fields) -> None:
        data = json.dumps(dict(type=kind, **fields))
        self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())
        self.wfile.flush()

    def do_POST(self) -> None:
        path = self.path.split("?", 1)[0]
        length = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(length) if length else b"{}"
        if path == "/v1/messages/count_tokens":
            payload = json.dumps({"input_tokens": 10}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
            return
        if path != "/v1/messages":
            self.send_response(404)
            self.end_headers()
            return

        body = json.loads(raw)
        model = body["model"]
        user_text, tool_results = latest_turn(body.get("messages", []))

        try:
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()

            if "toolu_reply_read" in tool_results:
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
                return

            if "turn-one-prompt" in user_text:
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

            if "turn-two-prompt" in user_text:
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

            if "turn-three-interrupt" in user_text:
                t3_entered.set()
                self._event(
                    "message_start",
                    message=dict(
                        id="msg_reply_3",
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
                    delta=dict(type="text_delta", text="Interrupted partial "),
                )
                t3_partial_sent.set()
                if not t3_release.wait(timeout=15):
                    return
                self._event("content_block_stop", index=0)
                self._event(
                    "message_delta",
                    delta=dict(stop_reason="end_turn", stop_sequence=None),
                    usage=dict(output_tokens=3),
                )
                self._event("message_stop")
                return

            if "turn-four-after-interrupt" in user_text:
                t4_entered.set()
                if not t4_finish.wait(timeout=15):
                    return
                self._event(
                    "message_start",
                    message=dict(
                        id="msg_reply_4",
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
                    delta=dict(type="text_delta", text="Recovered after interrupt."),
                )
                self._event("content_block_stop", index=0)
                self._event(
                    "message_delta",
                    delta=dict(stop_reason="end_turn", stop_sequence=None),
                    usage=dict(output_tokens=4),
                )
                self._event("message_stop")
                return

            if "turn-five-resumed" in user_text:
                t5_entered.set()
                if not t5_send_partial.wait(timeout=15):
                    return
                self._event(
                    "message_start",
                    message=dict(
                        id="msg_reply_5",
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
                    delta=dict(type="text_delta", text="Resumed "),
                )
                t5_partial_sent.set()
                if not t5_finish.wait(timeout=15):
                    return
                self._event(
                    "content_block_delta",
                    index=0,
                    delta=dict(type="text_delta", text="reply ok."),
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
                    id="msg_fallback",
                    type="message",
                    role="assistant",
                    model=model,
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
                usage=dict(output_tokens=2),
            )
            self._event("message_stop")
        except (BrokenPipeError, ConnectionResetError):
            pass


def launch_pty(home: Path, env: dict, sock: Path, extra_launch: list[str], extra_native: list[str]):
    master, slave = pty.openpty()
    output = bytearray()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
    proc = subprocess.Popen(
        [
            *harnctl,
            "cli",
            "launch",
            "--inspect-socket",
            str(sock),
            *extra_launch,
            "--",
            *extra_native,
        ],
        cwd=home,
        env=env,
        stdin=slave,
        stdout=slave,
        stderr=slave,
        start_new_session=True,
    )
    os.close(slave)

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

    def close() -> None:
        if proc.poll() is None:
            os.killpg(proc.pid, signal.SIGTERM)
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait(timeout=3)
        os.close(master)

    return proc, output, drain, close


def run_test(home: Path, port: int) -> None:
    config = home / ".claude"
    config.mkdir()
    sock = home / "reply.sock"
    sock_resumed = home / "reply-resumed.sock"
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

    caps_proc = invoke("bindings", timeout=20.0)
    assert caps_proc.returncode == 0, (caps_proc.returncode, caps_proc.stderr, caps_proc.stdout[:300])
    caps = json.loads(caps_proc.stdout)["result"]
    assert caps["version_match"], caps["installed_version"]
    reply_cap = caps["interfaces"]["runtime"]["reply"]
    assert reply_cap["implemented"] is True, reply_cap
    assert reply_cap["available"] is None, reply_cap
    assert reply_cap["command"] == "runtime inspect reply", reply_cap

    # Negative cases before launch
    assert invoke("runtime", "inspect", "reply").returncode != 0
    assert invoke("runtime", "inspect", "reply", "--socket", str(sock)).returncode != 0
    assert invoke("runtime", "inspect", "reply", "--socket", str(sock), "extra").returncode != 0

    (config / ".claude.json").write_text(json.dumps(dict(
        hasCompletedOnboarding=True,
        theme="dark",
        lastOnboardingVersion=caps["installed_version"],
        projects={str(home): dict(hasTrustDialogAccepted=True)},
    )))

    session_id = None
    proc, output, drain, close = launch_pty(home, env, sock, [], ["--permission-mode", "acceptEdits"])
    try:
        # Wait for composer ready
        deadline = time.monotonic() + 12
        ready = False
        while time.monotonic() < deadline:
            drain()
            assert proc.poll() is None, output[-250:]
            reply = invoke("runtime", "inspect", "draft", "--socket", str(sock), timeout=5)
            if reply.returncode == 0 and json.loads(reply.stdout)["result"] == {"text": "", "cursor_offset": 0}:
                ready = True
                break
        assert ready, "Claude composer did not become ready"
        drain(0.1)

        instances = json.loads(invoke("registry", "session", "discover").stdout)["result"]["sessions"]
        instance_row, = [item for item in instances if item.get("pid") == proc.pid]
        instance = instance_row["id"]
        session_id = instance_row["session_id"]
        target = ["--instance", instance, "--socket", str(sock)]

        connected = json.loads(invoke("bindings", *target).stdout)["result"]
        assert connected["instance_id"] == instance
        assert connected["interfaces"]["runtime"]["reply"]["available"] is True
        assert invoke("runtime", "inspect", "reply", "--socket", str(sock), "--instance", "unknown").returncode != 0

        def read_reply():
            res = invoke("runtime", "inspect", "reply", *target)
            assert res.returncode == 0, res.stderr
            record = json.loads(res.stdout)
            assert record["meta"] == {
                "harness": "claude",
                "namespace": "runtime", "binding": "reply",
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
        sent = invoke("runtime", "send", *target, "--text", "turn-one-prompt")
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
        sent2 = invoke("runtime", "send", *target, "--text", "turn-two-prompt")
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

        # 9. Turn 3 interrupted mid-stream -> stopped turn must never report completed or leak stale preview
        sent3 = invoke("runtime", "send", *target, "--text", "turn-three-interrupt")
        assert sent3.returncode == 0 and json.loads(sent3.stdout)["result"]["accepted"], sent3.stderr
        deadline = time.monotonic() + 10
        while not t3_partial_sent.is_set() and time.monotonic() < deadline:
            drain()
        assert t3_partial_sent.is_set(), "Turn 3 partial chunk not sent"

        partial_t3 = wait_reply(lambda r: r["status"] == "partial" and r["text"] == "Interrupted partial ")
        assert partial_t3["message_id"] == "msg_reply_3", partial_t3

        active3 = json.loads(invoke("runtime", "inspect", "turn.active", *target).stdout)["result"]
        assert active3["active"] is True and active3["interruptible"] is True, active3
        cancelled3 = invoke("runtime", "turn", "cancel", *target, "--generation", str(active3["generation"]))
        assert cancelled3.returncode == 0, (cancelled3.stderr, cancelled3.stdout)

        stopped_t3 = wait_reply(lambda r: r["turn_active"] is False)
        assert stopped_t3["status"] != "completed", stopped_t3

        # 10. Turn 4 after interrupt -> pre-stream MUST be absent (no stale Turn 3 preview/transcript attribution)
        draft3 = json.loads(invoke("runtime", "inspect", "draft", *target).stdout)["result"]["text"]
        if draft3:
            assert invoke("runtime", "draft", "edit", *target, "--expect", draft3, "--text", "").returncode == 0

        sent4 = invoke("runtime", "send", *target, "--text", "turn-four-after-interrupt")
        assert sent4.returncode == 0 and json.loads(sent4.stdout)["result"]["accepted"], sent4.stderr
        deadline = time.monotonic() + 10
        while not t4_entered.is_set() and time.monotonic() < deadline:
            drain()
        assert t4_entered.is_set(), "Turn 4 request did not arrive"

        waiting_t4 = wait_reply(lambda r: r["turn_active"] is True)
        assert waiting_t4["status"] == "absent", waiting_t4
        assert waiting_t4["text"] is None and waiting_t4["message_id"] is None, waiting_t4

        t4_finish.set()
        done_t4 = wait_reply(
            lambda r: r["status"] == "completed" and r["turn_active"] is False and r["message_id"] == "msg_reply_4"
        )
        assert done_t4["text"] == "Recovered after interrupt.", done_t4
        resumed_turn_index = done_t4["turn_index"]
        assert resumed_turn_index >= 3, done_t4
    finally:
        for ev in (t1_send_partial, t1_finish, t2_send_tool, t2_send_final_partial, t2_finish, t3_release, t4_finish):
            ev.set()
        close()

    # Negative case after first process exit
    assert invoke("runtime", "inspect", "reply", "--socket", str(sock)).returncode != 0

    # 11. Resumed session (--resume): UI submitCount resets to 0 while transcript turn_index >= 3.
    # Verify idle readback and that a new active turn does NOT falsely attribute Turn 4.
    proc2, output2, drain2, close2 = launch_pty(
        home, env, sock_resumed, ["--resume", session_id], ["--permission-mode", "acceptEdits"]
    )
    try:
        deadline = time.monotonic() + 15
        ready2 = False
        while time.monotonic() < deadline:
            drain2()
            assert proc2.poll() is None, output2[-250:]
            reply = invoke("runtime", "inspect", "draft", "--socket", str(sock_resumed), timeout=5)
            if reply.returncode == 0 and json.loads(reply.stdout)["result"] == {"text": "", "cursor_offset": 0}:
                ready2 = True
                break
        assert ready2, "Resumed Claude composer did not become ready"
        drain2(0.1)

        target2 = ["--socket", str(sock_resumed)]

        def read_reply2():
            res = invoke("runtime", "inspect", "reply", *target2)
            assert res.returncode == 0, res.stderr
            return json.loads(res.stdout)["result"]

        def wait_reply2(predicate, timeout=8.0):
            deadline = time.monotonic() + timeout
            last = None
            while time.monotonic() < deadline:
                drain2()
                last = read_reply2()
                if predicate(last):
                    return last
            raise AssertionError(f"Resumed condition not met; last reply: {last}")

        resumed_idle = wait_reply2(lambda r: r["status"] == "completed" and r["message_id"] == "msg_reply_4")
        assert resumed_idle["turn_active"] is False, resumed_idle
        assert resumed_idle["turn_index"] == resumed_turn_index, resumed_idle

        sent5 = invoke("runtime", "send", *target2, "--text", "turn-five-resumed")
        assert sent5.returncode == 0 and json.loads(sent5.stdout)["result"]["accepted"], sent5.stderr
        deadline = time.monotonic() + 10
        while not t5_entered.is_set() and time.monotonic() < deadline:
            drain2()
        assert t5_entered.is_set(), "Turn 5 resumed request did not arrive"

        waiting_t5 = wait_reply2(lambda r: r["turn_active"] is True)
        assert waiting_t5["status"] == "absent", waiting_t5
        assert waiting_t5["text"] is None and waiting_t5["message_id"] is None, waiting_t5

        t5_send_partial.set()
        deadline = time.monotonic() + 10
        while not t5_partial_sent.is_set() and time.monotonic() < deadline:
            drain2()
        assert t5_partial_sent.is_set(), "Turn 5 partial chunk not sent"

        partial_t5 = wait_reply2(lambda r: r["status"] == "partial" and r["text"] == "Resumed ")
        assert partial_t5["message_id"] == "msg_reply_5", partial_t5

        t5_finish.set()
        done_t5 = wait_reply2(
            lambda r: r["status"] == "completed" and r["turn_active"] is False and r["message_id"] == "msg_reply_5"
        )
        assert done_t5["text"] == "Resumed reply ok.", done_t5
        assert done_t5["turn_index"] == resumed_turn_index + 1, done_t5

        print("Live reply inspection (absent, partial, completed, tool-use, interrupted, resumed no-stale-attribution) verified.")
    finally:
        for ev in (t5_send_partial, t5_finish):
            ev.set()
        close2()


with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-") as tmp, ThreadingHTTPServer(
    ("127.0.0.1", 0), ReplyMessages
) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        run_test(Path(tmp).resolve(), server.server_port)
    finally:
        for ev in (
            t1_send_partial,
            t1_finish,
            t2_send_tool,
            t2_send_final_partial,
            t2_finish,
            t3_release,
            t4_finish,
            t5_send_partial,
            t5_finish,
        ):
            ev.set()
        server.shutdown()
