"""Disposable Claude macOS PTY integration test for AskUserQuestion inspection and answering."""

MEMBERS = ['question', 'question.answer']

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

requests_log = []
events = {
    "single_sent": threading.Event(),
    "single_result": threading.Event(),
    "multi_select_sent": threading.Event(),
    "multi_question_sent": threading.Event(),
    "write_sent": threading.Event(),
}
blocked_write_path = ""


class QuestionMessages(BaseHTTPRequestHandler):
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

        if any(b.get("tool_use_id") == "toolu_q_single" for b in tool_results):
            events["single_result"].set()
            self._send_text(body["model"], "answered-single-ok")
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

        if "trigger-multiselect-question" in user_text and not events["multi_select_sent"].is_set():
            self._send_tool_use(
                body["model"],
                "toolu_q_multi",
                "AskUserQuestion",
                {
                    "questions": [
                        {
                            "question": "Which features should we enable?",
                            "header": "Features",
                            "options": [
                                {"label": "Metrics", "description": "Emit telemetry"},
                                {"label": "Tracing", "description": "Emit traces"},
                            ],
                            "multiSelect": True,
                        }
                    ]
                },
            )
            events["multi_select_sent"].set()
            return

        if "trigger-two-questions" in user_text and not events["multi_question_sent"].is_set():
            self._send_tool_use(
                body["model"],
                "toolu_q_two",
                "AskUserQuestion",
                {
                    "questions": [
                        {
                            "question": "Which environment?",
                            "header": "Env",
                            "options": [
                                {"label": "Staging", "description": "Pre-production"},
                                {"label": "Production", "description": "Live"},
                            ],
                            "multiSelect": False,
                        },
                        {
                            "question": "Which region?",
                            "header": "Region",
                            "options": [
                                {"label": "US", "description": "United States"},
                                {"label": "EU", "description": "Europe"},
                            ],
                            "multiSelect": False,
                        },
                    ]
                },
            )
            events["multi_question_sent"].set()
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


def run_test(home: Path, port: int) -> None:
    global blocked_write_path
    config = home / ".claude"
    config.mkdir()
    sock = home / "question.sock"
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
    for op in ("question", "question.answer"):
        assert caps["interfaces"]["runtime"][op]["implemented"] is True, op
        assert caps["interfaces"]["runtime"][op]["available"] is None, op

    assert invoke("runtime", "inspect", "question", "--socket", str(sock)).returncode != 0
    assert (
        invoke(
            "runtime",
            "question",
            "answer",
            "--socket",
            str(sock),
            "--expect",
            "Which storage backend should we use?",
            "--choice",
            "Postgres",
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

        # Wait for composer ready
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
        assert connected["interfaces"]["runtime"]["question"]["available"] is True
        assert connected["interfaces"]["runtime"]["question.answer"]["available"] is True

        def inspect_question():
            res = invoke("runtime", "inspect", "question", *target)
            assert res.returncode == 0, (res.stderr, res.stdout)
            record = json.loads(res.stdout)
            assert record["meta"] == {
                "harness": "claude",
                "namespace": "runtime", "binding": "question",
                "implementation": "inspector",
                "outcome": "observed",
            }
            return record["result"]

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
            last_err = None
            while time.monotonic() < deadline:
                drain(0.05)
                res = invoke("runtime", "inspect", "question", *target)
                if res.returncode == 0:
                    last = json.loads(res.stdout)["result"]
                    q = last.get("question")
                    if last["pending"] and q and q["request_id"] == request_id and q["ready"]:
                        return q
                else:
                    last_err = res.stderr
            raise AssertionError(
                f"Question {request_id} did not become ready: last={last} err={last_err} "
                f"reqs={len(requests_log)} single_sent={events['single_sent'].is_set()} "
                f"tail={json.dumps(requests_log[-1].get('messages', []))[-400:] if requests_log else None}"
            )

        def submit_prompt(text: str) -> None:
            sent = invoke("runtime", "send", *target, "--text", text)
            assert sent.returncode == 0 and json.loads(sent.stdout)["result"]["accepted"], (
                text,
                sent.stderr,
                sent.stdout,
            )

        # 1. Idle state: no pending question, answer fails closed (both with and without request-id), wrong instance fails closed
        assert inspect_question() == {"pending": False, "question": None}
        assert (
            invoke(
                "runtime",
                "question",
                "answer",
                *target,
                "--expect",
                "Which storage backend should we use?",
                "--choice",
                "Postgres",
            ).returncode
            != 0
        )
        assert (
            invoke(
                "runtime",
                "question",
                "answer",
                *target,
                "--request-id",
                "toolu_none",
                "--expect",
                "Which storage backend should we use?",
                "--choice",
                "Postgres",
            ).returncode
            != 0
        )
        assert (
            invoke("runtime", "inspect", "question", "--socket", str(sock), "--instance", "unknown").returncode
            != 0
        )

        # 2. Single-select AskUserQuestion: inspect, reject invalid/mismatched, then explicitly answer
        submit_prompt("trigger-single-question")
        q = wait_pending("toolu_q_single")
        assert q == {
            "request_id": "toolu_q_single",
            "phase": "question",
            "prompt": "Which storage backend should we use?",
            "header": "Storage",
            "multi_select": False,
            "question_index": 0,
            "question_count": 1,
            "ready": True,
            "in_text_input": False,
            "selector_disabled": False,
            "all_questions_answered": False,
            "choices": [
                {
                    "value": "SQLite",
                    "label": "SQLite",
                    "description": "Embedded single-file store",
                    "disabled": False,
                    "kind": "declared",
                    "selectable": True,
                    "preview": None,
                },
                {
                    "value": "Postgres",
                    "label": "Postgres",
                    "description": "Client-server relational DB",
                    "disabled": False,
                    "kind": "declared",
                    "selectable": True,
                    "preview": None,
                },
            ],
            "questions": [
                {
                    "prompt": "Which storage backend should we use?",
                    "header": "Storage",
                    "multi_select": False,
                    "choices": [
                        {
                            "value": "SQLite",
                            "label": "SQLite",
                            "description": "Embedded single-file store",
                            "disabled": False,
                            "kind": "declared",
                            "selectable": True,
                            "preview": None,
                        },
                        {
                            "value": "Postgres",
                            "label": "Postgres",
                            "description": "Client-server relational DB",
                            "disabled": False,
                            "kind": "declared",
                            "selectable": True,
                            "preview": None,
                        },
                    ],
                }
            ],
            "answers": {},
            "question_states": {},
            "asked": q["asked"],
            "hide_submit_tab": q["hide_submit_tab"],
            "hide_other_row": q["hide_other_row"],
            "pasted_contents_count": 0,
        }, q

        # Fail-closed checks while pending (including missing and stale --request-id)
        for bad_args in (
            ["--expect", "Which storage backend should we use?", "--choice", "Postgres"],
            ["--request-id", "", "--expect", "Which storage backend should we use?", "--choice", "Postgres"],
            ["--request-id", "toolu_q_single", "--expect", "Wrong prompt?", "--choice", "Postgres"],
            ["--request-id", "toolu_q_single", "--expect", "Which storage backend should we use?", "--choice", "MySQL"],
            ["--request-id", "toolu_q_single", "--expect", "Which storage backend should we use?", "--choice", "__other__"],
            ["--request-id", "toolu_q_single", "--expect", "Which storage backend should we use?", "--choice", ""],
            ["--request-id", "toolu_q_single", "--expect", "", "--choice", "Postgres"],
            [
                "--request-id",
                "toolu_stale",
                "--expect",
                "Which storage backend should we use?",
                "--choice",
                "Postgres",
            ],
        ):
            bad = invoke("runtime", "question", "answer", *target, *bad_args)
            assert bad.returncode != 0, (bad_args, bad.stdout, bad.stderr)

        # Still pending after rejected attempts
        assert inspect_question()["question"]["request_id"] == "toolu_q_single"

        # Valid explicit answer
        ans = invoke(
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
        assert ans.returncode == 0, (ans.stderr, ans.stdout)
        ans_record = json.loads(ans.stdout)
        assert ans_record["meta"] == {
            "harness": "claude",
            "namespace": "runtime", "binding": "question.answer",
            "implementation": "inspector",
            "outcome": "dispatched",
        }
        assert ans_record["result"] == {
            "accepted": True,
            "request_id": "toolu_q_single",
            "prompt": "Which storage backend should we use?",
            "choice": "Postgres",
        }
        assert inspect_question() == {"pending": False, "question": None}

        # Wait for Claude to send the tool_result to the mock server and return to idle
        deadline = time.monotonic() + 10
        while not events["single_result"].is_set() and time.monotonic() < deadline:
            drain(0.05)
        assert events["single_result"].is_set(), "Answered AskUserQuestion tool_result not sent"
        wait_idle()

        result_block = None
        for r in requests_log:
            for msg in r.get("messages", []):
                content = msg.get("content", [])
                if isinstance(content, list):
                    for block in content:
                        if (
                            isinstance(block, dict)
                            and block.get("type") == "tool_result"
                            and block.get("tool_use_id") == "toolu_q_single"
                        ):
                            result_block = block
        assert result_block is not None and "Postgres" in json.dumps(result_block), result_block

        # Stale replay fails closed
        assert (
            invoke(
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
            ).returncode
            != 0
        )

        # 3. Multi-select AskUserQuestion: inspectable, but answering fails closed
        submit_prompt("trigger-multiselect-question")
        q_multi = wait_pending("toolu_q_multi")
        assert q_multi["multi_select"] is True
        assert (
            invoke(
                "runtime",
                "question",
                "answer",
                *target,
                "--request-id",
                "toolu_q_multi",
                "--expect",
                "Which features should we enable?",
                "--choice",
                "Metrics",
            ).returncode
            != 0
        )
        assert inspect_question()["question"]["request_id"] == "toolu_q_multi"
        os.write(master, b"\x1b")
        wait_idle()

        # 4. Multi-question AskUserQuestion: inspectable with full questions[] list, but answering fails closed
        submit_prompt("trigger-two-questions")
        q_two = wait_pending("toolu_q_two")
        assert q_two["question_count"] == 2 and q_two["question_index"] == 0
        assert [item["prompt"] for item in q_two["questions"]] == [
            "Which environment?",
            "Which region?",
        ], q_two
        assert [c["value"] for c in q_two["questions"][1]["choices"]] == ["US", "EU"], q_two
        assert (
            invoke(
                "runtime",
                "question",
                "answer",
                *target,
                "--request-id",
                "toolu_q_two",
                "--expect",
                "Which environment?",
                "--choice",
                "Staging",
            ).returncode
            != 0
        )
        assert inspect_question()["question"]["request_id"] == "toolu_q_two"
        os.write(master, b"\x1b")
        wait_idle()

        # 5. Tool permission decision exclusion: prove Write prompt mounted via inspect approval,
        # then verify it is NOT exposed or answerable as a question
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
        assert inspect_question() == {"pending": False, "question": None}
        assert (
            invoke(
                "runtime",
                "question",
                "answer",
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

        print("AskUserQuestion inspection, single-select answer, fail-closed guards, and tool permission exclusion verified.")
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

    assert invoke("runtime", "inspect", "question", "--socket", str(sock)).returncode != 0
    assert (
        invoke(
            "runtime",
            "question",
            "answer",
            "--socket",
            str(sock),
            "--expect",
            "Which storage backend should we use?",
            "--choice",
            "Postgres",
        ).returncode
        != 0
    )


with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-") as tmp, ThreadingHTTPServer(
    ("127.0.0.1", 0), QuestionMessages
) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        run_test(Path(tmp).resolve(), server.server_port)
    finally:
        server.shutdown()
