"""Disposable Claude macOS PTY integration test for true active-turn steering without interrupt/restart."""

MEMBERS = ['turn.steer']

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

requests = []
turn1_entered = threading.Event()
turn1_release = threading.Event()
turn2_entered = threading.Event()
turn2_release = threading.Event()
turn3_entered = threading.Event()
turn3_release = threading.Event()


class ControlledSteerAPI(BaseHTTPRequestHandler):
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
        requests.append(body)
        idx = len(requests)
        msgs_text = json.dumps(body.get("messages", []))

        if "turn-3-cancel" in msgs_text:
            turn3_entered.set()
            if not turn3_release.wait(timeout=15):
                return

        try:
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            self._event(
                "message_start",
                message=dict(
                    id=f"msg_steer_{idx}",
                    type="message",
                    role="assistant",
                    model=body["model"],
                    content=[],
                    usage=dict(input_tokens=8, output_tokens=0),
                ),
            )

            if "turn-1-steer" in msgs_text and "toolu_steer_1" not in msgs_text:
                turn1_entered.set()
                if not turn1_release.wait(timeout=20):
                    return
                self._event(
                    "content_block_start",
                    index=0,
                    content_block=dict(type="tool_use", id="toolu_steer_1", name="Bash", input={}),
                )
                self._event(
                    "content_block_delta",
                    index=0,
                    delta=dict(
                        type="input_json_delta",
                        partial_json=json.dumps({"command": "echo step-1-ok"}),
                    ),
                )
                self._event("content_block_stop", index=0)
                self._event(
                    "message_delta",
                    delta=dict(stop_reason="tool_use", stop_sequence=None),
                    usage=dict(output_tokens=1),
                )
                self._event("message_stop")
                return

            if "turn-2-steer" in msgs_text and "toolu_steer_2" not in msgs_text:
                turn2_entered.set()
                if not turn2_release.wait(timeout=20):
                    return
                self._event(
                    "content_block_start",
                    index=0,
                    content_block=dict(type="tool_use", id="toolu_steer_2", name="Bash", input={}),
                )
                self._event(
                    "content_block_delta",
                    index=0,
                    delta=dict(
                        type="input_json_delta",
                        partial_json=json.dumps({"command": "echo step-2-ok"}),
                    ),
                )
                self._event("content_block_stop", index=0)
                self._event(
                    "message_delta",
                    delta=dict(stop_reason="tool_use", stop_sequence=None),
                    usage=dict(output_tokens=1),
                )
                self._event("message_stop")
                return

            reply_text = "steered-ack-2" if "turn-2-steer" in msgs_text else "steered-ack-1"
            self._event("content_block_start", index=0, content_block=dict(type="text", text=""))
            self._event("content_block_delta", index=0, delta=dict(type="text_delta", text=reply_text))
            self._event("content_block_stop", index=0)
            self._event(
                "message_delta",
                delta=dict(stop_reason="end_turn", stop_sequence=None),
                usage=dict(output_tokens=1),
            )
            self._event("message_stop")
        except (BrokenPipeError, ConnectionResetError):
            pass


def run_test(home: Path, port: int) -> None:
    config = home / ".claude"
    config.mkdir()
    sock = home / "steer.sock"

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
    cap = caps["interfaces"]["runtime"]["turn.steer"]
    assert cap["implemented"] is True, cap
    assert cap["available"] is None, cap
    assert cap["command"] == "runtime turn steer", cap
    assert cap["contract"]["effect"] == "submit", cap

    # Negative CLI checks before launch.
    assert invoke("runtime", "turn", "steer").returncode != 0
    assert invoke("runtime", "turn", "steer", "--socket", str(sock)).returncode != 0
    assert invoke("runtime", "turn", "steer", "--text", "early").returncode != 0
    assert invoke("runtime", "turn", "steer", "--socket", str(sock), "--text", "early").returncode != 0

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
                "--tools",
                "Bash",
                "--allowedTools",
                "Bash",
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

        def read(operation: str):
            result = invoke("runtime", "inspect", operation, "--socket", str(sock))
            assert result.returncode == 0, (operation, result.stderr)
            record = json.loads(result.stdout)
            assert record["meta"] == {
                "harness": "claude",
                "namespace": "runtime", "binding": operation,
                "implementation": "inspector",
                "outcome": "observed",
            }
            return record["result"]

        def expect_draft(text: str, cursor: int, timeout: float = 12.0) -> None:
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

        expect_draft("", 0, timeout=12.0)

        instances = json.loads(invoke("registry", "session", "discover").stdout)["result"]["sessions"]
        (instance,) = [item["id"] for item in instances if item.get("pid") == proc.pid]
        target = ["--instance", instance, "--socket", str(sock)]

        connected = json.loads(invoke("bindings", *target).stdout)["result"]
        assert connected["interfaces"]["runtime"]["turn.steer"]["available"] is True

        def is_idle(st):
            return st["query_active"] is False and st["loading"] is False

        assert is_idle(read("turn.status"))

        # Reject steering while idle (must never start a turn).
        idle_rej = invoke("runtime", "turn", "steer", *target, "--text", "too-early")
        assert idle_rej.returncode != 0 and "no active turn" in idle_rej.stderr, (idle_rej.returncode, idle_rej.stderr)
        assert len(requests) == 0

        # Reject invalid text and generation inputs.
        for bad_text in ("", "   ", "\n\t", "/clear", "!ls"):
            assert invoke("runtime", "turn", "steer", *target, "--text", bad_text).returncode != 0
        for bad_gen in ("0", "-1", "abc", ""):
            assert invoke("runtime", "turn", "steer", *target, "--generation", bad_gen, "--text", "ok").returncode != 0

        # Start Turn 1 (multi-step turn with a Bash tool call).
        sent1 = invoke("runtime", "send", *target, "--text", "turn-1-steer")
        assert sent1.returncode == 0, (sent1.stderr, sent1.stdout)
        assert turn1_entered.wait(timeout=10.0), "turn 1 model request never started"
        drain(0.15)

        active1 = read("turn.active")
        assert active1["active"] is True and active1["generation"] == 1, active1

        # Populate user composer draft via inspector (never keystrokes) and verify turn steer refuses to overwrite it.
        keep_draft = "KEEP_USER_DRAFT"
        edited = invoke("runtime", "draft", "edit", *target, "--text", keep_draft)
        assert edited.returncode == 0, (edited.stderr, edited.stdout)
        expect_draft(keep_draft, len(keep_draft))

        draft_rej = invoke("runtime", "turn", "steer", *target, "--generation", "1", "--text", "do-not-overwrite")
        assert draft_rej.returncode != 0 and "empty draft" in draft_rej.stderr, (draft_rej.returncode, draft_rej.stderr)
        expect_draft(keep_draft, len(keep_draft))

        cleared = invoke("runtime", "draft", "edit", *target, "--text", "", "--expect", keep_draft)
        assert cleared.returncode == 0, cleared.stderr
        expect_draft("", 0)

        steer1_text = "STEER_SAME_TURN_ALPHA"
        steer1 = invoke("runtime", "turn", "steer", *target, "--generation", "1", "--text", steer1_text)
        assert steer1.returncode == 0, (steer1.stderr, steer1.stdout)
        assert json.loads(steer1.stdout) == {
            "meta": {
                "harness": "claude",
                "namespace": "runtime", "binding": "turn.steer",
                "implementation": "inspector",
                "outcome": "dispatched",
            },
            "result": {
                "accepted": True,
                "requested_delivery": "mid_turn",
                "generation": 1,
                "wait": False,
                "queue_length": 1,
            },
        }
        expect_draft("", 0)
        assert read("turn.active")["generation"] == 1

        # Wait for Turn 1's second model step (tool_result + steered message in SAME turn) and completion.
        deadline = time.monotonic() + 10.0
        turn1_release.set()
        while time.monotonic() < deadline:
            drain(0.1)
            if len(requests) >= 2 and is_idle(read("turn.status")):
                break
        assert len(requests) == 2, len(requests)
        last_msg_1 = requests[1]["messages"][-1]
        assert last_msg_1["role"] == "user", last_msg_1
        blocks_1 = last_msg_1["content"]
        assert any(
            isinstance(b, dict)
            and b.get("type") == "tool_result"
            and b.get("tool_use_id") == "toolu_steer_1"
            and "step-1-ok" in str(b.get("content", ""))
            for b in blocks_1
        ), blocks_1
        assert any(
            isinstance(b, dict)
            and b.get("type") == "text"
            and steer1_text in b.get("text", "")
            for b in blocks_1
        ), blocks_1

        reply1 = read("reply")
        assert reply1["status"] == "completed" and reply1["turn_index"] == 1 and reply1["text"] == "steered-ack-1", reply1

        # Idle again: stale generation 1 rejects.
        stale_idle = invoke("runtime", "turn", "steer", *target, "--generation", "1", "--text", "too-late")
        assert stale_idle.returncode != 0 and "no active turn" in stale_idle.stderr, stale_idle.stderr

        # Start Turn 2: verify stale generation mismatch and omitted --generation steering.
        sent2 = invoke("runtime", "send", *target, "--text", "turn-2-steer")
        assert sent2.returncode == 0, sent2.stderr
        assert turn2_entered.wait(timeout=10.0), "turn 2 model request never started"
        drain(0.15)

        active2 = read("turn.active")
        assert active2["active"] is True and active2["generation"] == 2, active2

        mismatch = invoke("runtime", "turn", "steer", *target, "--generation", "1", "--text", "wrong-gen")
        assert mismatch.returncode != 0 and "mismatch" in mismatch.stderr, mismatch.stderr

        steer2_text = "STEER_SAME_TURN_BETA"
        steer2 = invoke("runtime", "turn", "steer", *target, "--text", f"  {steer2_text}  ")
        assert steer2.returncode == 0, (steer2.stderr, steer2.stdout)
        assert json.loads(steer2.stdout) == {
            "meta": {
                "harness": "claude",
                "namespace": "runtime", "binding": "turn.steer",
                "implementation": "inspector",
                "outcome": "dispatched",
            },
            "result": {
                "accepted": True,
                "requested_delivery": "mid_turn",
                "generation": 2,
                "wait": False,
                "queue_length": 1,
            },
        }

        deadline = time.monotonic() + 10.0
        turn2_release.set()
        while time.monotonic() < deadline:
            drain(0.1)
            if len(requests) >= 4 and is_idle(read("turn.status")):
                break
        assert len(requests) == 4, len(requests)
        last_msg_2 = requests[3]["messages"][-1]
        assert last_msg_2["role"] == "user", last_msg_2
        blocks_2 = last_msg_2["content"]
        assert any(
            isinstance(b, dict)
            and b.get("type") == "tool_result"
            and b.get("tool_use_id") == "toolu_steer_2"
            and "step-2-ok" in str(b.get("content", ""))
            for b in blocks_2
        ), blocks_2
        assert any(
            isinstance(b, dict)
            and b.get("type") == "text"
            and steer2_text in b.get("text", "")
            for b in blocks_2
        ), blocks_2

        reply2 = read("reply")
        assert reply2["status"] == "completed" and reply2["turn_index"] == 2 and reply2["text"] == "steered-ack-2", reply2

        # Start Turn 3 and cancel it: steering an interrupted/cancelled turn must reject.
        sent3 = invoke("runtime", "send", *target, "--text", "turn-3-cancel")
        assert sent3.returncode == 0, sent3.stderr
        assert turn3_entered.wait(timeout=10.0), "turn 3 never entered"
        drain(0.15)
        active3 = read("turn.active")
        assert active3["active"] is True and active3["generation"] == 3, active3
        cancelled = invoke("runtime", "turn", "cancel", *target, "--generation", "3")
        assert cancelled.returncode == 0, cancelled.stderr
        turn3_release.set()
        after_cancel = invoke("runtime", "turn", "steer", *target, "--generation", "3", "--text", "after-cancel")
        assert after_cancel.returncode != 0
        print("True active-turn steering without interrupt or UI driving verified.")
    finally:
        turn1_release.set()
        turn2_release.set()
        turn3_release.set()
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
    assert invoke("runtime", "turn", "steer", "--socket", str(sock), "--text", "after-exit").returncode != 0


with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-") as tmp, ThreadingHTTPServer(
    ("127.0.0.1", 0), ControlledSteerAPI
) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        run_test(Path(tmp).resolve(), server.server_port)
    finally:
        turn1_release.set()
        turn2_release.set()
        turn3_release.set()
        server.shutdown()
