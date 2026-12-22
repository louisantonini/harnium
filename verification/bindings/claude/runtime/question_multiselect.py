"""Disposable Claude macOS PTY integration test for multi-select AskUserQuestion answering."""

MEMBERS = ['question.answer-multi']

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
from verification.fixtures.claude.fixture import harnctl

requests_log = []
events = {
    "multi_two_sent": threading.Event(),
    "multi_two_result": threading.Event(),
    "multi_one_sent": threading.Event(),
    "multi_one_result": threading.Event(),
    "multi_dirty_sent": threading.Event(),
    "single_sent": threading.Event(),
    "single_result": threading.Event(),
    "two_questions_sent": threading.Event(),
    "write_sent": threading.Event(),
}
blocked_write_path = ""


class MultiSelectQuestionMessages(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def _event(self, kind: str, **fields) -> None:
        data = json.dumps(dict(type=kind, **fields))
        self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())
        self.wfile.flush()

    def _send_tool_use(self, model: str, tool_id: str, name: str, payload: dict) -> None:
        self._event(
            "message_start",
            message=dict(
                id=f"msg_{tool_id}",
                type="message",
                role="assistant",
                model=model,
                content=[],
                usage=dict(input_tokens=10, output_tokens=0),
            ),
        )
        self._event(
            "content_block_start",
            index=0,
            content_block=dict(type="tool_use", id=tool_id, name=name, input={}),
        )
        self._event(
            "content_block_delta",
            index=0,
            delta=dict(type="input_json_delta", partial_json=json.dumps(payload)),
        )
        self._event("content_block_stop", index=0)
        self._event(
            "message_delta",
            delta=dict(stop_reason="tool_use", stop_sequence=None),
            usage=dict(output_tokens=12),
        )
        self._event("message_stop")

    def _send_text(self, model: str, text: str) -> None:
        self._event(
            "message_start",
            message=dict(
                id="msg_ok",
                type="message",
                role="assistant",
                model=model,
                content=[],
                usage=dict(input_tokens=8, output_tokens=0),
            ),
        )
        self._event("content_block_start", index=0, content_block=dict(type="text", text=""))
        self._event("content_block_delta", index=0, delta=dict(type="text_delta", text=text))
        self._event("content_block_stop", index=0)
        self._event(
            "message_delta",
            delta=dict(stop_reason="end_turn", stop_sequence=None),
            usage=dict(output_tokens=2),
        )
        self._event("message_stop")

    def do_POST(self) -> None:
        path = self.path.split("?", 1)[0]
        length = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(length) if length else b"{}"
        if path == "/v1/messages/count_tokens":
            payload = json.dumps({"input_tokens": 8}).encode()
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
        requests_log.append(body)
        messages = body.get("messages", [])
        turn_msgs = []
        for msg in reversed(messages):
            if msg.get("role") == "assistant":
                break
            turn_msgs.append(msg)
        tool_results = []
        user_texts = []
        for msg in turn_msgs:
            content = msg.get("content", [])
            if isinstance(content, list):
                for block in content:
                    if not isinstance(block, dict):
                        continue
                    if block.get("type") == "tool_result":
                        tool_results.append(block)
                    elif block.get("type") == "text":
                        user_texts.append(block.get("text", ""))
            elif isinstance(content, str):
                user_texts.append(content)
        user_text = "\n".join(user_texts)

        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        if any(b.get("tool_use_id") == "toolu_q_multi_two" for b in tool_results):
            events["multi_two_result"].set()
            self._send_text(body["model"], "answered-multi-two-ok")
            return

        if any(b.get("tool_use_id") == "toolu_q_multi_one" for b in tool_results):
            events["multi_one_result"].set()
            self._send_text(body["model"], "answered-multi-one-ok")
            return

        if any(b.get("tool_use_id") == "toolu_q_single" for b in tool_results):
            events["single_result"].set()
            self._send_text(body["model"], "answered-single-ok")
            return

        if "trigger-multi-two" in user_text and not events["multi_two_sent"].is_set():
            self._send_tool_use(
                body["model"],
                "toolu_q_multi_two",
                "AskUserQuestion",
                {
                    "questions": [
                        {
                            "question": "Which features should we enable?",
                            "header": "Features",
                            "options": [
                                {"label": "Metrics", "description": "Emit telemetry"},
                                {"label": "Tracing", "description": "Emit traces"},
                                {"label": "Logging", "description": "Emit logs"},
                            ],
                            "multiSelect": True,
                        }
                    ]
                },
            )
            events["multi_two_sent"].set()
            return

        if "trigger-multi-one" in user_text and not events["multi_one_sent"].is_set():
            self._send_tool_use(
                body["model"],
                "toolu_q_multi_one",
                "AskUserQuestion",
                {
                    "questions": [
                        {
                            "question": "Which outputs do you want?",
                            "header": "Outputs",
                            "options": [
                                {"label": "JSON", "description": "Structured JSON"},
                                {"label": "CSV", "description": "Comma-separated values"},
                            ],
                            "multiSelect": True,
                        }
                    ]
                },
            )
            events["multi_one_sent"].set()
            return

        if "trigger-multi-dirty" in user_text and not events["multi_dirty_sent"].is_set():
            self._send_tool_use(
                body["model"],
                "toolu_q_multi_dirty",
                "AskUserQuestion",
                {
                    "questions": [
                        {
                            "question": "Which checks should run?",
                            "header": "Checks",
                            "options": [
                                {"label": "Lint", "description": "Static analysis"},
                                {"label": "Tests", "description": "Unit tests"},
                            ],
                            "multiSelect": True,
                        }
                    ]
                },
            )
            events["multi_dirty_sent"].set()
            return

        if "trigger-single-question" in user_text and not events["single_sent"].is_set():
            self._send_tool_use(
                body["model"],
                "toolu_q_single",
                "AskUserQuestion",
                {
                    "questions": [
                        {
                            "question": "Which storage backend should we use?",
                            "header": "Storage",
                            "options": [
                                {"label": "SQLite", "description": "Embedded single-file store"},
                                {"label": "Postgres", "description": "Client-server relational DB"},
                            ],
                            "multiSelect": False,
                        }
                    ]
                },
            )
            events["single_sent"].set()
            return

        if "trigger-two-questions" in user_text and not events["two_questions_sent"].is_set():
            self._send_tool_use(
                body["model"],
                "toolu_q_two_multi",
                "AskUserQuestion",
                {
                    "questions": [
                        {
                            "question": "Which regions?",
                            "header": "Regions",
                            "options": [
                                {"label": "US", "description": "United States"},
                                {"label": "EU", "description": "Europe"},
                            ],
                            "multiSelect": True,
                        },
                        {
                            "question": "Which tier?",
                            "header": "Tier",
                            "options": [
                                {"label": "Standard", "description": "Default tier"},
                                {"label": "Dedicated", "description": "Isolated tier"},
                            ],
                            "multiSelect": True,
                        },
                    ]
                },
            )
            events["two_questions_sent"].set()
            return

        if "trigger-write-permission" in user_text and not events["write_sent"].is_set():
            self._send_tool_use(
                body["model"],
                "toolu_write_perm",
                "Write",
                {
                    "file_path": blocked_write_path,
                    "content": "should not be written",
                },
            )
            events["write_sent"].set()
            return

        self._send_text(body["model"], "local-ok")


def find_tool_result(tool_use_id: str):
    for r in requests_log:
        for msg in r.get("messages", []):
            content = msg.get("content", [])
            if isinstance(content, list):
                for block in content:
                    if (
                        isinstance(block, dict)
                        and block.get("type") == "tool_result"
                        and block.get("tool_use_id") == tool_use_id
                    ):
                        return block
    return None


def run_test(home: Path, port: int) -> None:
    global blocked_write_path
    config = home / ".claude"
    config.mkdir()
    sock = home / "question-multi.sock"
    blocked_write = home / "should-not-exist.txt"
    blocked_write_path = str(blocked_write)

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
    assert caps_proc.returncode == 0, (caps_proc.returncode, caps_proc.stderr)
    caps = json.loads(caps_proc.stdout)["result"]
    assert caps["version_match"], caps["installed_version"]
    assert caps["interfaces"]["runtime"]["question.answer-multi"]["implemented"] is True
    assert caps["interfaces"]["runtime"]["question.answer-multi"]["available"] is None

    # Fails closed before launch
    assert (
        invoke(
            "runtime",
            "question",
            "answer-multi",
            "--socket",
            str(sock),
            "--request-id",
            "toolu_none",
            "--expect",
            "Which features should we enable?",
            "--choice",
            "Metrics",
        ).returncode
        != 0
    )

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
            [
                *harnctl,
                "cli",
                "launch",
                "--inspect-socket",
                str(sock),
                "--",
                "--permission-mode",
                "default",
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

        def drain_loop() -> None:
            while not stop_drain.is_set():
                if not select.select([master], [], [], 0.05)[0]:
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

        drainer = threading.Thread(target=drain_loop, daemon=True)
        drainer.start()

        def drain(duration: float = 0.05) -> None:
            time.sleep(duration)

        deadline = time.monotonic() + 12
        ready = False
        while time.monotonic() < deadline:
            drain()
            assert proc.poll() is None, output[-250:]
            reply = invoke("runtime", "inspect", "draft", "--socket", str(sock), timeout=5)
            if reply.returncode == 0 and json.loads(reply.stdout)["result"] == {
                "text": "",
                "cursor_offset": 0,
            }:
                ready = True
                break
        assert ready, "Claude composer did not become ready"

        instances = json.loads(invoke("registry", "session", "discover").stdout)["result"]["sessions"]
        (instance,) = [item["id"] for item in instances if item.get("pid") == proc.pid]
        target = ["--instance", instance, "--socket", str(sock)]

        connected = json.loads(invoke("bindings", *target).stdout)["result"]
        assert connected["interfaces"]["runtime"]["question.answer-multi"]["available"] is True

        def inspect_question():
            res = invoke("runtime", "inspect", "question", *target)
            assert res.returncode == 0, (res.stderr, res.stdout)
            return json.loads(res.stdout)["result"]

        def wait_idle(timeout: float = 10.0) -> None:
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                drain(0.05)
                res = invoke("runtime", "inspect", "turn.status", *target)
                if res.returncode == 0:
                    st = json.loads(res.stdout)["result"]
                    if st["query_active"] is False and st["loading"] is False:
                        return
            raise AssertionError("Turn did not return to idle")

        def wait_pending(request_id: str, timeout: float = 10.0) -> dict:
            deadline = time.monotonic() + timeout
            last = None
            while time.monotonic() < deadline:
                drain(0.05)
                res = invoke("runtime", "inspect", "question", *target)
                if res.returncode == 0:
                    last = json.loads(res.stdout)["result"]
                    q = last.get("question")
                    if last["pending"] and q and q["request_id"] == request_id and q["ready"]:
                        return q
            raise AssertionError(f"Question {request_id} did not become ready: last={last}")

        def submit_prompt(text: str) -> None:
            sent = invoke("runtime", "send", *target, "--text", text)
            assert sent.returncode == 0 and json.loads(sent.stdout)["result"]["accepted"], (
                text,
                sent.stderr,
                sent.stdout,
            )

        # 1. Idle state & wrong instance fail closed
        assert inspect_question() == {"pending": False, "question": None}
        assert (
            invoke(
                "runtime",
                "question",
                "answer-multi",
                *target,
                "--request-id",
                "toolu_none",
                "--expect",
                "Which features should we enable?",
                "--choice",
                "Metrics",
            ).returncode
            != 0
        )
        assert (
            invoke(
                "runtime",
                "question",
                "answer-multi",
                "--socket",
                str(sock),
                "--instance",
                "unknown",
                "--request-id",
                "toolu_none",
                "--expect",
                "Which features should we enable?",
                "--choice",
                "Metrics",
            ).returncode
            != 0
        )

        # 2. Multi-select AskUserQuestion with 3 options: reject all invalid inputs before dispatch, then select 2
        submit_prompt("trigger-multi-two")
        q_multi = wait_pending("toolu_q_multi_two")
        assert q_multi["multi_select"] is True
        assert [c["value"] for c in q_multi["choices"]] == ["Metrics", "Tracing", "Logging"]

        for bad_args in (
            ["--expect", "Which features should we enable?", "--choice", "Metrics"],
            ["--request-id", "", "--expect", "Which features should we enable?", "--choice", "Metrics"],
            ["--request-id", "toolu_stale", "--expect", "Which features should we enable?", "--choice", "Metrics"],
            ["--request-id", "toolu_q_multi_two", "--expect", "Wrong prompt?", "--choice", "Metrics"],
            ["--request-id", "toolu_q_multi_two", "--expect", "", "--choice", "Metrics"],
            ["--request-id", "toolu_q_multi_two", "--expect", "Which features should we enable?", "--choice", "Unknown"],
            [
                "--request-id",
                "toolu_q_multi_two",
                "--expect",
                "Which features should we enable?",
                "--choice",
                "Metrics",
                "--choice",
                "Unknown",
            ],
            [
                "--request-id",
                "toolu_q_multi_two",
                "--expect",
                "Which features should we enable?",
                "--choice",
                "Metrics",
                "--choice",
                "Metrics",
            ],
            ["--request-id", "toolu_q_multi_two", "--expect", "Which features should we enable?", "--choice", "__other__"],
            ["--request-id", "toolu_q_multi_two", "--expect", "Which features should we enable?", "--choice", "__chat__"],
            ["--request-id", "toolu_q_multi_two", "--expect", "Which features should we enable?", "--choice", ""],
        ):
            bad = invoke("runtime", "question", "answer-multi", *target, *bad_args)
            assert bad.returncode != 0, (bad_args, bad.stdout, bad.stderr)

        # Existing single-select control still refuses multi-select
        assert (
            invoke(
                "runtime",
                "question",
                "answer",
                *target,
                "--request-id",
                "toolu_q_multi_two",
                "--expect",
                "Which features should we enable?",
                "--choice",
                "Metrics",
            ).returncode
            != 0
        )

        # Prompt is still pending and untouched after all rejected attempts
        assert inspect_question()["question"]["request_id"] == "toolu_q_multi_two"

        # Valid multi-select answer with 2 choices
        ans = invoke(
            "runtime",
            "question",
            "answer-multi",
            *target,
            "--request-id",
            "toolu_q_multi_two",
            "--expect",
            "Which features should we enable?",
            "--choice",
            "Metrics",
            "--choice",
            "Logging",
        )
        assert ans.returncode == 0, (ans.stderr, ans.stdout)
        ans_record = json.loads(ans.stdout)
        assert ans_record["meta"] == {
            "harness": "claude",
            "namespace": "runtime", "binding": "question.answer-multi",
            "implementation": "inspector",
            "outcome": "dispatched",
        }
        assert ans_record["result"] == {
            "accepted": True,
            "request_id": "toolu_q_multi_two",
            "prompt": "Which features should we enable?",
            "choices": ["Metrics", "Logging"],
        }
        assert inspect_question() == {"pending": False, "question": None}

        deadline = time.monotonic() + 10
        while not events["multi_two_result"].is_set() and time.monotonic() < deadline:
            drain(0.05)
        assert events["multi_two_result"].is_set(), "Answered multi-select tool_result not sent"
        wait_idle()

        rb = find_tool_result("toolu_q_multi_two")
        assert rb is not None, "Missing tool_result for toolu_q_multi_two"
        rb_text = json.dumps(rb)
        assert "Metrics, Logging" in rb_text and "Tracing" not in rb_text, rb

        # Stale replay fails closed
        assert (
            invoke(
                "runtime",
                "question",
                "answer-multi",
                *target,
                "--request-id",
                "toolu_q_multi_two",
                "--expect",
                "Which features should we enable?",
                "--choice",
                "Metrics",
            ).returncode
            != 0
        )

        # 3. Multi-select AskUserQuestion answered with a single choice
        submit_prompt("trigger-multi-one")
        q_one = wait_pending("toolu_q_multi_one")
        assert q_one["multi_select"] is True
        ans_one = invoke(
            "runtime",
            "question",
            "answer-multi",
            *target,
            "--request-id",
            "toolu_q_multi_one",
            "--expect",
            "Which outputs do you want?",
            "--choice",
            "CSV",
        )
        assert ans_one.returncode == 0, (ans_one.stderr, ans_one.stdout)
        assert json.loads(ans_one.stdout)["result"] == {
            "accepted": True,
            "request_id": "toolu_q_multi_one",
            "prompt": "Which outputs do you want?",
            "choices": ["CSV"],
        }
        deadline = time.monotonic() + 10
        while not events["multi_one_result"].is_set() and time.monotonic() < deadline:
            drain(0.05)
        assert events["multi_one_result"].is_set(), "Single-option multi-select tool_result not sent"
        wait_idle()
        rb_one = find_tool_result("toolu_q_multi_one")
        assert rb_one is not None and "CSV" in json.dumps(rb_one) and "JSON" not in json.dumps(rb_one), rb_one

        # 4. Guarded state: refuse multi-select if user already toggled an option in the TUI
        submit_prompt("trigger-multi-dirty")
        wait_pending("toolu_q_multi_dirty")
        os.write(master, b" ")
        drain(0.25)
        dirty_res = invoke(
            "runtime",
            "question",
            "answer-multi",
            *target,
            "--request-id",
            "toolu_q_multi_dirty",
            "--expect",
            "Which checks should run?",
            "--choice",
            "Tests",
        )
        assert dirty_res.returncode != 0, (dirty_res.stdout, dirty_res.stderr)
        assert inspect_question()["question"]["request_id"] == "toolu_q_multi_dirty"
        os.write(master, b"\x1b")
        wait_idle()

        # 5. Single-select prompt: answer-multi fails closed, existing single-select answer still works
        submit_prompt("trigger-single-question")
        q_single = wait_pending("toolu_q_single")
        assert q_single["multi_select"] is False
        assert (
            invoke(
                "runtime",
                "question",
                "answer-multi",
                *target,
                "--request-id",
                "toolu_q_single",
                "--expect",
                "Which storage backend should we use?",
                "--choice",
                "Postgres",
            ).returncode
            != 0
        )
        assert inspect_question()["question"]["request_id"] == "toolu_q_single"
        single_ok = invoke(
            "runtime",
            "question",
            "answer",
            *target,
            "--request-id",
            "toolu_q_single",
            "--expect",
            "Which storage backend should we use?",
            "--choice",
            "Postgres",
        )
        assert single_ok.returncode == 0, (single_ok.stderr, single_ok.stdout)
        deadline = time.monotonic() + 10
        while not events["single_result"].is_set() and time.monotonic() < deadline:
            drain(0.05)
        assert events["single_result"].is_set()
        wait_idle()

        # 6. Multi-question multi-select prompt fails closed
        submit_prompt("trigger-two-questions")
        q_two = wait_pending("toolu_q_two_multi")
        assert q_two["multi_select"] is True and q_two["question_count"] == 2
        assert (
            invoke(
                "runtime",
                "question",
                "answer-multi",
                *target,
                "--request-id",
                "toolu_q_two_multi",
                "--expect",
                "Which regions?",
                "--choice",
                "US",
                "--choice",
                "EU",
            ).returncode
            != 0
        )
        assert inspect_question()["question"]["request_id"] == "toolu_q_two_multi"
        os.write(master, b"\x1b")
        wait_idle()

        # 7. Tool permission prompt exclusion
        submit_prompt("trigger-write-permission")
        deadline = time.monotonic() + 10
        mounted_approval = None
        while time.monotonic() < deadline:
            drain(0.05)
            ap_res = invoke("runtime", "inspect", "approval", *target)
            if ap_res.returncode == 0:
                ap_pending = json.loads(ap_res.stdout)["result"]["pending"]
                if ap_pending is not None and ap_pending["id"] == "toolu_write_perm":
                    mounted_approval = ap_pending
                    break
        assert mounted_approval is not None, "Write tool permission dialog did not mount"
        assert (
            invoke(
                "runtime",
                "question",
                "answer-multi",
                *target,
                "--request-id",
                "toolu_write_perm",
                "--expect",
                "Create file",
                "--choice",
                "Yes",
            ).returncode
            != 0
        )
        assert not blocked_write.exists(), "Tool permission decision must not be bypassed"

        print("Multi-select AskUserQuestion answering, guarded state, fail-closed checks, and single-select preservation verified.")
    finally:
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

    assert (
        invoke(
            "runtime",
            "question",
            "answer-multi",
            "--socket",
            str(sock),
            "--request-id",
            "toolu_q_multi_two",
            "--expect",
            "Which features should we enable?",
            "--choice",
            "Metrics",
        ).returncode
        != 0
    )


with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-") as tmp, ThreadingHTTPServer(
    ("127.0.0.1", 0), MultiSelectQuestionMessages
) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        run_test(Path(tmp).resolve(), server.server_port)
    finally:
        server.shutdown()
