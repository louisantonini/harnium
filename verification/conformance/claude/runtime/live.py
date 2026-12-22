"""Disposable Claude macOS PTY integration test for live conversation inspection."""

MEMBERS = ['subagents', 'turn.stream']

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

sys.dont_write_bytecode = True
from verification.fixtures.claude.fixture import binary, harnctl

stream_tool_started = threading.Event()
stream_tool_release = threading.Event()
subagent_entered = threading.Event()
subagent_release = threading.Event()
subagent_turn_done = threading.Event()


class LiveMessages(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def _event(self, kind: str, **fields) -> None:
        data = json.dumps(dict(type=kind, **fields))
        self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())
        self.wfile.flush()

    def do_POST(self) -> None:
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        messages_json = json.dumps(body.get("messages", []))

        is_subagent_trigger = "live-subagent-trigger" in messages_json and "tool_result" not in messages_json
        is_subagent_call = "live-subagent-prompt" in messages_json and "tool_result" not in messages_json
        is_subagent_finish = "live-subagent-done" in messages_json

        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        if is_subagent_trigger:
            self._event(
                "message_start",
                message=dict(
                    id="msg_sub_trigger",
                    type="message",
                    role="assistant",
                    model=body["model"],
                    content=[],
                    usage=dict(input_tokens=10, output_tokens=0),
                ),
            )
            # Emit thinking block so turn.stream captures thinking indicator
            self._event(
                "content_block_start",
                index=0,
                content_block=dict(type="thinking", thinking=""),
            )
            self._event(
                "content_block_delta",
                index=0,
                delta=dict(type="thinking_delta", thinking="planning live probe"),
            )
            self._event("content_block_stop", index=0)

            # Stream Agent tool_use block and hold mid-stream so turn.stream observes it
            self._event(
                "content_block_start",
                index=1,
                content_block=dict(type="tool_use", id="toolu_live_agent_1", name="Agent", input={}),
            )
            payload = json.dumps(dict(description="live probe worker", prompt="live-subagent-prompt"))
            half = len(payload) // 2
            self._event(
                "content_block_delta",
                index=1,
                delta=dict(type="input_json_delta", partial_json=payload[:half]),
            )
            stream_tool_started.set()
            stream_tool_release.wait(timeout=15)
            self._event(
                "content_block_delta",
                index=1,
                delta=dict(type="input_json_delta", partial_json=payload[half:]),
            )
            self._event("content_block_stop", index=1)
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
                    id="msg_sub_reply",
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
                delta=dict(type="text_delta", text="live-subagent-done"),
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


def run_test(home: Path, port: int) -> None:
    config = home / ".claude"
    config.mkdir()
    sock = home / "live.sock"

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
    for op in ("subagents", "turn.stream"):
        assert caps["interfaces"]["runtime"][op]["implemented"] is True, op
        assert caps["interfaces"]["runtime"][op]["available"] is None, op
        # Negative cases before launch
        assert invoke("runtime", "inspect", op).returncode != 0, op
        assert invoke("runtime", "inspect", op, "--socket", str(sock)).returncode != 0, op
        assert invoke("runtime", "inspect", op, "--socket", str(sock), "extra").returncode != 0, op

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

        def read(operation: str):
            result = invoke("runtime", "inspect", operation, "--socket", str(sock))
            assert result.returncode == 0, (operation, result.stderr)
            record=json.loads(result.stdout)
            assert record["meta"] == {"harness":"claude","namespace": "runtime", "binding":operation,"implementation":"inspector","outcome":"observed"}
            return record["result"]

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

        # Idle states
        assert read("subagents") == {"running": 0, "subagents": []}
        idle_stream = read("turn.stream")
        assert idle_stream == {
            "tool_uses": [],
            "thinking": None,
            "user_input_on_processing": None,
            "placeholder_origin": None,
            "following_prompts_on_processing": [],
            "placeholder_waited_in_queue": False,
            "tool_progress": [],
            "prompts_awaiting_model": [],
            "settled_reply": [],
            "omitted_fields": [],
        }, idle_stream

        # Submit prompt
        os.write(master, b"live-subagent-trigger")
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            drain()
            if read("draft") == {"text": "live-subagent-trigger", "cursor_offset": len("live-subagent-trigger")}:
                break
        os.write(master, b"\r")

        # 1. Verify active turn.stream (thinking + streaming tool_use)
        deadline = time.monotonic() + 10
        while not stream_tool_started.is_set() and time.monotonic() < deadline:
            drain()
        assert stream_tool_started.is_set(), "Streaming tool_use did not start"

        streaming = None
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            drain()
            state = read("turn.stream")
            if state["tool_uses"] and state["thinking"] is not None:
                streaming = state
                break
        assert streaming is not None, read("turn.stream")
        assert streaming["tool_uses"] == [{
            "index": 1,
            "id": "toolu_live_agent_1",
            "name": "Agent",
            "type": "tool_use",
            "input": {},
            "extra": None,
        }], streaming
        assert streaming["thinking"]["streaming"] is False, streaming
        assert isinstance(streaming["thinking"]["streaming_ended_at"], (int, float)), streaming
        assert streaming["thinking"]["thinking_present"] is True, streaming
        assert streaming["thinking"]["redacted_fields"] == ["thinking"], streaming
        assert "planning live probe" not in json.dumps(streaming), streaming
        assert streaming["user_input_on_processing"] == "live-subagent-trigger", streaming
        assert streaming["placeholder_origin"] == {"kind": "human"}, streaming
        assert streaming["placeholder_waited_in_queue"] is False, streaming
        stream_tool_release.set()

        # 2. Verify active subagents
        deadline = time.monotonic() + 10
        while not subagent_entered.is_set() and time.monotonic() < deadline:
            drain()
        assert subagent_entered.is_set(), "Subagent request did not arrive"

        active = None
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            drain()
            state = read("subagents")
            if state["running"] >= 1 and state["subagents"]:
                active = state
                break
        assert active is not None, read("subagents")
        assert active["running"] == 1, active
        assert len(active["subagents"]) == 1, active
        agent = active["subagents"][0]
        assert isinstance(agent["id"], str) and agent["id"], agent
        assert agent["type"] == "local_agent", agent
        assert agent["status"] == "running", agent
        assert agent["description"] == "live probe worker", agent
        assert agent["tool_use_id"] == "toolu_live_agent_1", agent
        assert agent["background"] is True, agent

        # Release subagent and verify return to idle
        subagent_release.set()
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            drain(0.1)
            if (
                subagent_turn_done.is_set()
                and read("subagents") == {"running": 0, "subagents": []}
                and read("turn.stream")["tool_uses"] == []
            ):
                break
        assert subagent_turn_done.is_set(), "Main turn after subagent did not finish"
        assert read("subagents") == {"running": 0, "subagents": []}
        assert read("turn.stream")["tool_uses"] == []
        print("Live subagents and turn.stream inspection (idle, active, completed, negative cases) verified.")
    finally:
        stream_tool_release.set()
        subagent_release.set()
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

    # Negative cases after process exit
    for op in ("subagents", "turn.stream"):
        assert invoke("runtime", "inspect", op, "--socket", str(sock)).returncode != 0, op


with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-") as tmp, ThreadingHTTPServer(
    ("127.0.0.1", 0), LiveMessages
) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        run_test(Path(tmp).resolve(), server.server_port)
    finally:
        stream_tool_release.set()
        subagent_release.set()
        server.shutdown()
