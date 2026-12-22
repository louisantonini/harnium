"""Disposable Claude macOS PTY integration test for subagents.details inspection."""

MEMBERS = ['subagents.details', 'turn.active']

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

subagent_entered = threading.Event()
subagent_release = threading.Event()
turn_done = threading.Event()

SECRET_DESC = "SECRET_DESC_AGENT_DETAILS"
SECRET_PROMPT = "SECRET_PROMPT_AGENT_DETAILS_NEVER_EXPOSE"
SECRET_TRANSCRIPT = "SECRET_TRANSCRIPT_AGENT_DETAILS_NEVER_EXPOSE"


class AgentDetailsMessages(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def _event(self, kind: str, **fields) -> None:
        data = json.dumps(dict(type=kind, **fields))
        self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())
        self.wfile.flush()

    def do_POST(self) -> None:
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        messages_json = json.dumps(body.get("messages", []))

        is_trigger = "details-subagent-trigger" in messages_json and "tool_result" not in messages_json
        is_subagent_call = SECRET_PROMPT in messages_json and "tool_result" not in messages_json
        is_finish = SECRET_TRANSCRIPT in messages_json or "toolu_details_1" in messages_json

        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        resume = "continuation-probe" in messages_json and "toolu_send" not in messages_json
        if resume:
            self.server.resume_context = messages_json
        if "resumedAgentId" in messages_json:
            for message in body["messages"]:
                for part in message.get("content", []):
                    if isinstance(part, dict) and part.get("tool_use_id") == "toolu_send":
                        self.server.resume_receipt = json.loads(part["content"][0]["text"])
        if SECRET_TRANSCRIPT in messages_json and "toolu_send" in messages_json:
            self.server.completed_context = messages_json

        if is_trigger or resume:
            self._event(
                "message_start",
                message=dict(
                    id="msg_details_resume" if resume else "msg_details_trigger",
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
                content_block=dict(type="tool_use", id="toolu_send" if resume else "toolu_details_1",
                                   name="SendMessage" if resume else "Agent", input={}),
            )
            payload = json.dumps(
                dict(
                    description=SECRET_DESC,
                    prompt=SECRET_PROMPT,
                    subagent_type="Explore",
                    run_in_background=True,
                )
            )
            if resume:
                payload = json.dumps(dict(to=self.server.child_id, message="finish-probe", summary="finish"))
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
            if not subagent_entered.is_set():
                subagent_entered.set()
                if not subagent_release.wait(timeout=45) or self.server.child_id:
                    return
            self._event(
                "message_start",
                message=dict(
                    id="msg_details_sub",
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
                delta=dict(type="text_delta", text=SECRET_TRANSCRIPT),
            )
            self._event("content_block_stop", index=0)
            self._event(
                "message_delta",
                delta=dict(stop_reason="end_turn", stop_sequence=None),
                usage=dict(output_tokens=6),
            )
            self._event("message_stop")
            return

        self._event(
            "message_start",
            message=dict(
                id="msg_details_ok",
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
        if is_finish:
            turn_done.set()


def run_test(home: Path, server, interrupt_child: bool) -> None:
    port = server.server_port
    server.child_id = None
    os.chmod(home, 0o700)
    config = home / ".claude"
    config.mkdir()
    sock = home / "agents.sock"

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

    # Pre-launch discovery and negative cases
    caps_proc = invoke("bindings", timeout=20.0)
    assert caps_proc.returncode == 0, (caps_proc.returncode, caps_proc.stderr)
    caps = json.loads(caps_proc.stdout)["result"]
    assert caps["version_match"], caps["installed_version"]
    ref = caps["interfaces"]["runtime"]["subagents.details"]
    assert ref["implemented"] is True, ref
    assert ref["available"] is None, ref
    assert invoke("runtime", "inspect", "subagents.details").returncode != 0
    assert invoke("runtime", "inspect", "subagents.details", "--socket", str(sock)).returncode != 0
    assert invoke("runtime", "inspect", "subagents.details", "--socket", str(sock), "--status", "bogus").returncode != 0
    assert invoke("runtime", "inspect", "subagents.details", "--socket", str(sock), "--id", "bad id").returncode != 0
    assert invoke("runtime", "inspect", "subagents.details", "--socket", str(sock), "extra").returncode != 0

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

        def read_details(*extra_args):
            res = invoke("runtime", "inspect", "subagents.details", "--socket", str(sock), *extra_args)
            assert res.returncode == 0, (extra_args, res.stderr, res.stdout)
            for secret in (SECRET_DESC, SECRET_PROMPT, SECRET_TRANSCRIPT):
                assert secret not in res.stdout, f"private text leaked: {secret}"
            record = json.loads(res.stdout)
            assert record["meta"] == {
                "harness": "claude",
                "namespace": "runtime", "binding": "subagents.details",
                "implementation": "inspector",
                "outcome": "observed",
            }
            return record["result"]

        # Wait for composer ready
        deadline = time.monotonic() + 15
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

        # Capabilities reports available with live socket
        caps_live = json.loads(invoke("bindings", "--socket", str(sock), timeout=20.0).stdout)["result"]
        assert caps_live["interfaces"]["runtime"]["subagents.details"]["available"] is True

        # 1. Empty / idle state
        idle = read_details()
        assert idle == {
            "running": 0,
            "total": 0,
            "matched": 0,
            "counts": {"running": 0, "completed": 0, "failed": 0, "stopped": 0, "other": 0},
            "agents": [],
        }, idle

        # Reject malformed --id even on live socket
        bad_id = invoke("runtime", "inspect", "subagents.details", "--socket", str(sock), "--id", "../escape")
        assert bad_id.returncode != 0 and "invalid subagent id" in bad_id.stderr

        # Submit prompt to trigger background subagent
        sent = invoke("runtime", "send", "--socket", str(sock), "--text", "details-subagent-trigger")
        assert sent.returncode == 0, (sent.stderr, sent.stdout)

        # 2. Running subagent state
        deadline = time.monotonic() + 12
        while not subagent_entered.is_set() and time.monotonic() < deadline:
            drain()
        assert subagent_entered.is_set(), "Subagent request did not arrive"

        active = None
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            drain()
            state = read_details()
            if state["running"] >= 1 and state["agents"]:
                active = state
                break
        assert active is not None, read_details()
        assert active["running"] == 1, active
        assert active["total"] == 1, active
        assert active["matched"] == 1, active
        assert active["counts"] == {"running": 1, "completed": 0, "failed": 0, "stopped": 0, "other": 0}, active

        running_agent = active["agents"][0]
        stable_id = running_agent["id"]
        assert isinstance(stable_id, str) and stable_id, running_agent
        assert running_agent["agent_id"] == stable_id, running_agent
        assert running_agent["task_type"] == "local_agent", running_agent
        assert running_agent["agent_type"] == "Explore", running_agent
        assert running_agent["status"] == "running", running_agent
        assert running_agent["active"] is True, running_agent
        assert running_agent["background"] is True, running_agent
        assert running_agent["tool_use_id"] == "toolu_details_1", running_agent
        assert isinstance(running_agent["owner_agent_id"], str) and running_agent["owner_agent_id"], running_agent
        assert running_agent["parent_agent_id"] is None, running_agent
        assert running_agent["spawn_depth"] == 1, running_agent
        assert isinstance(running_agent["started_at_ms"], int) and running_agent["started_at_ms"] > 0, running_agent
        assert running_agent["ended_at_ms"] is None, running_agent
        assert running_agent["duration_ms"] is None, running_agent

        # Filter checks while running
        by_id = read_details("--id", stable_id)
        assert by_id["matched"] == 1 and by_id["agents"][0]["id"] == stable_id
        missing_id = read_details("--id", "nonexistent_agent_id")
        assert missing_id["total"] == 1 and missing_id["matched"] == 0 and missing_id["agents"] == []
        by_running = read_details("--status", "running")
        assert by_running["matched"] == 1 and by_running["agents"][0]["id"] == stable_id
        by_completed = read_details("--status", "completed")
        assert by_completed["total"] == 1 and by_completed["matched"] == 0 and by_completed["agents"] == []

        # Parent turn completion and session idleness differ while a background child runs.
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            drain()
            if turn_done.is_set():
                turn = invoke("runtime", "inspect", "turn.active", "--socket", str(sock))
                assert turn.returncode == 0, turn.stderr
                result = json.loads(turn.stdout)["result"]
                if not result["active"] and result["last_turn_end"] == "completed":
                    break
        else:
            raise AssertionError("parent turn did not finish")
        registry = invoke("registry", "session", "discover", "--project", str(home))
        assert registry.returncode == 0, registry.stderr
        row, = json.loads(registry.stdout)["result"]["sessions"]
        assert row["pid"] == proc.pid and row["status"] == "busy", row
        assert read_details("--id", stable_id)["running"] == 1

        if interrupt_child:
            server.child_id = stable_id
            proc.terminate()
            deadline = time.monotonic() + 8
            while proc.poll() is None and time.monotonic() < deadline:
                drain()
            assert proc.returncode == 143
            subagent_release.set()
            sid = row["session_id"]
            resumed = invoke("cli", "launch", "--resume", sid, "--", "-p", "--output-format", "json",
                             "--allowedTools", "SendMessage", "Agent", "--", "continuation-probe", timeout=20)
            assert resumed.returncode == 0, resumed.stderr
            assert json.loads(resumed.stdout)["session_id"] == sid
            assert stable_id in server.resume_context and "process exited" in server.resume_context
            assert server.resume_receipt["resumedAgentId"] == stable_id
            assert f"<task-id>{stable_id}</task-id>" in server.completed_context
            assert "<status>completed</status>" in server.completed_context
            print("Interrupted Claude child resumed under the same ID through parent SendMessage.")
            return

        # 3. Release subagent and inspect completed lifecycle state (beyond counts!)
        subagent_release.set()
        completed_state = None
        deadline = time.monotonic() + 12
        while time.monotonic() < deadline:
            drain(0.1)
            state = read_details("--id", stable_id)
            if state["matched"] == 1 and state["agents"][0]["status"] == "completed":
                completed_state = state
                break
        assert completed_state is not None, read_details()
        assert completed_state["running"] == 0, completed_state
        assert completed_state["total"] == 1, completed_state
        assert completed_state["counts"] == {
            "running": 0,
            "completed": 1,
            "failed": 0,
            "stopped": 0,
            "other": 0,
        }, completed_state

        done_agent = completed_state["agents"][0]
        assert done_agent["id"] == stable_id, done_agent
        assert done_agent["agent_id"] == stable_id, done_agent
        assert done_agent["status"] == "completed", done_agent
        assert done_agent["active"] is False, done_agent
        assert done_agent["started_at_ms"] == running_agent["started_at_ms"], done_agent
        assert isinstance(done_agent["ended_at_ms"], int) and done_agent["ended_at_ms"] >= done_agent["started_at_ms"], done_agent
        assert done_agent["duration_ms"] == done_agent["ended_at_ms"] - done_agent["started_at_ms"], done_agent

        # Filter checks after completion
        assert read_details("--status", "completed")["matched"] == 1
        assert read_details("--status", "running")["matched"] == 0

        # Existing `inspect subagents` still reports empty running list (behavior preserved)
        legacy = invoke("runtime", "inspect", "subagents", "--socket", str(sock))
        assert legacy.returncode == 0, legacy.stderr
        assert json.loads(legacy.stdout)["result"] == {"running": 0, "subagents": []}

        print("Claude subagents.details (idle, running, completed, stable IDs, filters, privacy, negative cases) verified.")
    finally:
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

    # Post-exit negative case
    assert invoke("runtime", "inspect", "subagents.details", "--socket", str(sock)).returncode != 0


for interrupt_child in (False, True):
    subagent_entered.clear()
    subagent_release.clear()
    turn_done.clear()
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-agents-") as tmp, ThreadingHTTPServer(
        ("127.0.0.1", 0), AgentDetailsMessages
    ) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            run_test(Path(tmp).resolve(), server, interrupt_child)
        finally:
            subagent_release.set()
            server.shutdown()
