"""Disposable Claude 2.1.332 macOS PTY integration test for guarded turn cancellation."""

MEMBERS = ['turn.active', 'turn.cancel']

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

requests = []
stream_started = threading.Event()
stream_release = threading.Event()
prestream_entered = threading.Event()
prestream_release = threading.Event()


class InterruptMessages(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def _event(self, kind: str, **fields) -> None:
        data = json.dumps(dict(type=kind, **fields))
        self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())
        self.wfile.flush()

    def _latest_user_text(self, body: dict) -> str:
        messages = body.get("messages", [])
        for msg in reversed(messages):
            if msg.get("role") != "user":
                continue
            content = msg.get("content", "")
            if isinstance(content, str):
                return content
            if isinstance(content, list):
                parts = [
                    b.get("text", "")
                    for b in content
                    if isinstance(b, dict) and b.get("type") == "text"
                ]
                if parts:
                    return "\n".join(parts)
        return ""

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
        latest_user = self._latest_user_text(body)

        if "prestream-turn-to-interrupt" in latest_user:
            prestream_entered.set()
            if not prestream_release.wait(timeout=15):
                return

        try:
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            self._event(
                "message_start",
                message=dict(
                    id=f"msg_{len(requests)}",
                    type="message",
                    role="assistant",
                    model=body["model"],
                    content=[],
                    usage=dict(input_tokens=8, output_tokens=0),
                ),
            )
            self._event("content_block_start", index=0, content_block=dict(type="text", text=""))
            if "streaming-turn-to-interrupt" in latest_user:
                self._event("content_block_delta", index=0, delta=dict(type="text_delta", text="partial-stream-"))
                stream_started.set()
                if not stream_release.wait(timeout=15):
                    return
                self._event("content_block_delta", index=0, delta=dict(type="text_delta", text="finished"))
            else:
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


def run_test(home: Path, port: int) -> None:
    config = home / ".claude"
    config.mkdir()
    sock = home / "interrupt.sock"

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

    for op in ("turn.active", "turn.cancel"):
        assert caps["reference"][op]["implemented"] is True, op
        assert caps["reference"][op]["verified"] is True, op
        assert caps["reference"][op]["available"] is None, op
    # SDK Query.interrupt inventory must remain distinct from interactive TUI turn.cancel
    assert caps["reference"]["turn.interrupt"]["implemented"] is False

    # Pre-launch negative cases
    assert invoke("runtime", "inspect", "turn.active").returncode != 0
    assert invoke("runtime", "inspect", "turn.active", "--socket", str(sock)).returncode != 0
    assert invoke("runtime", "turn", "cancel", "--socket", str(sock)).returncode != 0
    assert invoke("runtime", "turn", "cancel", "--socket", str(sock), "--generation", "1").returncode != 0
    for bad in ("0", "-1", "abc", ""):
        assert invoke("runtime", "turn", "cancel", "--socket", str(sock), "--generation", bad).returncode != 0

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
            reply = invoke("runtime", "inspect", "draft", "--socket", str(sock), timeout=5)
            if reply.returncode == 0 and json.loads(reply.stdout)["result"] == {"text": "", "cursor_offset": 0}:
                ready = True
                break
        assert ready, "Claude composer did not become ready"
        drain(0.1)

        instances = json.loads(invoke("cli", "instances", "--all").stdout)["result"]
        instance, = [item["id"] for item in instances if item.get("pid") == proc.pid]
        target = ["--instance", instance, "--socket", str(sock)]

        connected = json.loads(invoke("capabilities", *target).stdout)["result"]
        assert connected["instance_id"] == instance
        assert connected["reference"]["turn.active"]["available"] is True
        assert connected["reference"]["turn.cancel"]["available"] is True

        def read_active():
            res = invoke("runtime", "inspect", "turn.active", *target)
            assert res.returncode == 0, res.stderr
            rec = json.loads(res.stdout)
            assert rec["meta"] == {
                "harness": "claude",
                "capability": "turn.active",
                "implementation": "inspector",
                "outcome": "observed",
            }
            return rec["result"]

        def read_status():
            res = invoke("runtime", "inspect", "turn.status", *target)
            assert res.returncode == 0, res.stderr
            return json.loads(res.stdout)["result"]

        idle = {"query_active": False, "loading": False}

        # Wrong instance rejected
        assert invoke("runtime", "inspect", "turn.active", "--socket", str(sock), "--instance", "unknown").returncode != 0
        assert invoke("runtime", "turn", "cancel", "--socket", str(sock), "--instance", "unknown", "--generation", "1").returncode != 0

        # Initial idle state
        assert read_active() == {
            "active": False,
            "generation": 0,
            "interruptible": False,
            "submit_count": 0,
            "last_turn_end": None,
        }
        assert invoke("runtime", "turn", "cancel", *target, "--generation", "1").returncode != 0

        # Turn 1: complete normally to establish a completed generation (1)
        sent1 = invoke("runtime", "send", *target, "--text", "baseline-turn")
        assert sent1.returncode == 0 and json.loads(sent1.stdout)["result"]["accepted"], sent1.stderr
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            drain(0.1)
            st = read_active()
            if len(requests) >= 1 and not st["active"] and st["submit_count"] == 1:
                break
        after1 = read_active()
        assert after1 == {
            "active": False,
            "generation": 1,
            "interruptible": False,
            "submit_count": 1,
            "last_turn_end": "completed",
        }, after1
        # Completed turn must not be interruptible
        assert invoke("runtime", "turn", "cancel", *target, "--generation", "1").returncode != 0

        # Turn 2: streaming turn held mid-stream
        sent2 = invoke("runtime", "send", *target, "--text", "streaming-turn-to-interrupt")
        assert sent2.returncode == 0 and json.loads(sent2.stdout)["result"]["accepted"], sent2.stderr
        deadline = time.monotonic() + 10
        while not stream_started.is_set() and time.monotonic() < deadline:
            drain()
        assert stream_started.is_set(), "Turn 2 streaming response did not start"

        active2 = None
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            drain()
            st = read_active()
            if st["active"] and st["interruptible"]:
                active2 = st
                break
        assert active2 is not None, read_active()
        gen2 = active2["generation"]
        assert gen2 == 2 and active2["submit_count"] == 2, active2

        # Stale, future, and invalid generations must fail closed without cancelling Turn 2
        for bad_gen in ("0", "1", "99", "-1", "abc"):
            rejected = invoke("runtime", "turn", "cancel", *target, "--generation", bad_gen)
            assert rejected.returncode != 0, (bad_gen, rejected.stdout)
        still_active = read_active()
        assert still_active["active"] is True and still_active["generation"] == gen2, still_active

        # Guarded cancellation of Turn 2 with exact generation
        cancelled2 = invoke("runtime", "turn", "cancel", *target, "--generation", str(gen2))
        assert cancelled2.returncode == 0, (cancelled2.stderr, cancelled2.stdout)
        rec2 = json.loads(cancelled2.stdout)
        assert rec2["meta"] == {
            "harness": "claude",
            "capability": "turn.cancel",
            "implementation": "inspector",
            "outcome": "confirmed",
        }, rec2
        assert rec2["result"]["interrupted"] is True, rec2
        assert rec2["result"]["generation"] == gen2, rec2
        next_gen2 = rec2["result"]["next_generation"]
        assert next_gen2 > gen2, rec2
        assert rec2["result"]["last_turn_end"] == "stopped", rec2

        # Verify session process survived and settled cleanly to idle
        assert proc.poll() is None
        assert json.loads(invoke("cli", "inspect", "session", instance).stdout)["result"]["pid"] == proc.pid
        assert read_status() == idle
        settled2 = read_active()
        assert settled2 == {
            "active": False,
            "generation": next_gen2,
            "interruptible": False,
            "submit_count": 2,
            "last_turn_end": "stopped",
        }, settled2

        # Replay of cancelled generation or current idle generation must fail closed
        assert invoke("runtime", "turn", "cancel", *target, "--generation", str(gen2)).returncode != 0
        assert invoke("runtime", "turn", "cancel", *target, "--generation", str(next_gen2)).returncode != 0

        # Clear draft if any, then Turn 3: pre-stream held turn
        draft2 = json.loads(invoke("runtime", "inspect", "draft", *target).stdout)["result"]["text"]
        if draft2:
            assert invoke("runtime", "draft", "edit", *target, "--expect", draft2, "--text", "").returncode == 0

        sent3 = invoke("runtime", "send", *target, "--text", "prestream-turn-to-interrupt")
        assert sent3.returncode == 0 and json.loads(sent3.stdout)["result"]["accepted"], sent3.stderr
        deadline = time.monotonic() + 10
        while not prestream_entered.is_set() and time.monotonic() < deadline:
            drain()
        assert prestream_entered.is_set(), "Turn 3 pre-stream request did not arrive"

        active3 = None
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            drain()
            st = read_active()
            if st["active"] and st["interruptible"]:
                active3 = st
                break
        assert active3 is not None, read_active()
        gen3 = active3["generation"]
        assert gen3 > next_gen2 and active3["submit_count"] == 3, active3

        cancelled3 = invoke("runtime", "turn", "cancel", *target, "--generation", str(gen3))
        assert cancelled3.returncode == 0, (cancelled3.stderr, cancelled3.stdout)
        rec3 = json.loads(cancelled3.stdout)
        assert rec3["meta"]["outcome"] == "confirmed", rec3
        assert rec3["result"]["interrupted"] is True and rec3["result"]["generation"] == gen3, rec3
        assert rec3["result"]["next_generation"] > gen3, rec3
        assert rec3["result"]["last_turn_end"] == "stopped", rec3
        assert read_status() == idle

        # Turn 4: verify subsequent session usability (clear restored draft if present, send, complete)
        draft3 = json.loads(invoke("runtime", "inspect", "draft", *target).stdout)["result"]["text"]
        if draft3:
            assert invoke("runtime", "draft", "edit", *target, "--expect", draft3, "--text", "").returncode == 0

        before_reqs = len(requests)
        sent4 = invoke("runtime", "send", *target, "--text", "follow-up-after-interrupt")
        assert sent4.returncode == 0 and json.loads(sent4.stdout)["result"]["accepted"], sent4.stderr
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            drain(0.1)
            st = read_active()
            if len(requests) > before_reqs and not st["active"] and st["submit_count"] == 4:
                break
        after4 = read_active()
        assert after4["active"] is False and after4["submit_count"] == 4, after4
        assert after4["last_turn_end"] == "completed", after4
        assert read_status() == idle
        assert any("follow-up-after-interrupt" in json.dumps(r.get("messages", [])) for r in requests[before_reqs:]), requests[before_reqs:]
        assert proc.poll() is None
        print("Guarded turn.active and turn.cancel (streaming, pre-stream, stale rejection, subsequent usability) verified.")
    finally:
        stream_release.set()
        prestream_release.set()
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

    # Post-exit negative cases
    assert invoke("runtime", "inspect", "turn.active", "--socket", str(sock)).returncode != 0
    assert invoke("runtime", "turn", "cancel", "--socket", str(sock), "--generation", "1").returncode != 0


with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-") as tmp, ThreadingHTTPServer(
    ("127.0.0.1", 0), InterruptMessages
) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        run_test(Path(tmp).resolve(), server.server_port)
    finally:
        stream_release.set()
        prestream_release.set()
        server.shutdown()
