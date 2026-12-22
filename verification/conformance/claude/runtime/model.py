"""Disposable Claude macOS PTY integration test for model inspection and guarded switching."""

MEMBERS = ['model', 'model.set']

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

REVISION = os.environ["HARNCTL_TARGET_REVISION"]

requests = []
hold_next = threading.Event()
held_entered = threading.Event()
held_release = threading.Event()


class ModelMessages(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        requests.append(body.get("model"))
        if hold_next.is_set():
            hold_next.clear()
            held_entered.set()
            held_release.wait(timeout=15)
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
                id=f"msg_{len(requests)}",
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


def launch_claude(home: Path, config: Path, sock: Path, port: int, extra_args=(), settings=None):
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
    (config / ".claude.json").write_text(
        json.dumps(
            dict(
                hasCompletedOnboarding=True,
                theme="dark",
                lastOnboardingVersion=REVISION,
                projects={str(home): dict(hasTrustDialogAccepted=True)},
            )
        )
    )
    if settings is not None:
        (config / "settings.json").write_text(json.dumps(settings))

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

    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
    proc = subprocess.Popen(
        [*harnctl, "cli", "launch", "--inspect-socket", str(sock), *extra_args],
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

    def wait_ready(timeout: float = 15.0) -> None:
        deadline = time.monotonic() + timeout
        last = None
        while time.monotonic() < deadline:
            drain()
            assert proc.poll() is None, "claude exited early"
            last = invoke("runtime", "inspect", "draft", "--socket", str(sock), timeout=5.0)
            if last.returncode == 0:
                return
        raise AssertionError(("timed out waiting for claude TUI", last.stderr if last else None))

    def send_and_wait_model(text: str) -> str:
        before = len(requests)
        sent = invoke("runtime", "send", "--socket", str(sock), "--text", text, timeout=10.0)
        assert sent.returncode == 0, (sent.returncode, sent.stderr, sent.stdout)
        deadline = time.monotonic() + 12.0
        while time.monotonic() < deadline:
            drain()
            ts = invoke("runtime", "inspect", "turn.status", "--socket", str(sock), timeout=5.0)
            if ts.returncode == 0:
                st = json.loads(ts.stdout)["result"]
                if len(requests) > before and not st["query_active"] and not st["loading"]:
                    return requests[before]
        raise AssertionError(("timed out waiting for turn completion", requests[before:]))

    def close() -> None:
        if proc.poll() is None:
            os.killpg(proc.pid, signal.SIGTERM)
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait(timeout=3)
        os.close(master)

    return env, invoke, drain, wait_ready, send_and_wait_model, close, proc


def run_default_and_switching(port: int) -> None:
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-model-def-") as tmp:
        home = Path(tmp).resolve()
        os.chmod(home, 0o700)
        config = home / ".claude"
        config.mkdir()
        sock = home / "model.sock"

        _, invoke, drain, wait_ready, send_and_wait_model, close, proc = launch_claude(
            home, config, sock, port
        )
        try:
            # Unavailable before socket is ready / on missing socket
            missing_sock = home / "missing.sock"
            assert invoke("runtime", "inspect", "model", "--socket", str(missing_sock)).returncode != 0
            assert invoke(
                "runtime", "model", "set", "--socket", str(missing_sock), "--expect-default", "--model", "haiku"
            ).returncode != 0

            wait_ready()

            # Discovery reports model and model.set
            caps_no_sock = json.loads(invoke("bindings", timeout=20.0).stdout)["result"]
            assert caps_no_sock["version_match"]
            assert caps_no_sock["interfaces"]["runtime"]["model"]["available"] is None
            assert caps_no_sock["interfaces"]["runtime"]["model.set"]["available"] is None

            caps_live = json.loads(
                invoke("bindings", "--socket", str(sock), timeout=20.0).stdout
            )["result"]
            assert caps_live["interfaces"]["runtime"]["model"]["available"] is True
            assert caps_live["interfaces"]["runtime"]["model.set"]["available"] is True

            # Respect --instance identity: fake session with mismatched PID must fail closed
            sessions_dir = config / "sessions"
            sessions_dir.mkdir(exist_ok=True)
            fake_pid = proc.pid + 99999
            (sessions_dir / f"{fake_pid}.json").write_text(
                json.dumps(
                    dict(
                        pid=fake_pid,
                        sessionId="wrong-instance-id",
                        cwd=str(home),
                        startedAt=int(time.time() * 1000),
                        kind="interactive",
                    )
                )
            )
            mismatch = invoke(
                "runtime", "inspect", "model", "--socket", str(sock), "--instance", "wrong-instance-id"
            )
            assert mismatch.returncode != 0, (mismatch.returncode, mismatch.stdout, mismatch.stderr)

            # Read-only initial default state
            insp = invoke("runtime", "inspect", "model", "--socket", str(sock))
            assert insp.returncode == 0, (insp.returncode, insp.stderr)
            rec = json.loads(insp.stdout)
            assert rec["meta"] == {
                "harness": "claude",
                "namespace": "runtime", "binding": "model",
                "implementation": "inspector",
                "outcome": "observed",
            }
            state = rec["result"]
            assert state["effective"] is None
            assert state["configured"] is None
            assert state["session_override"] is None
            assert state["source"] == "default"
            assert state["settings_model"] is None
            assert state["initial_layer"] is None
            assert state["turn_active"] is False

            # First turn uses default model
            default_wire_model = send_and_wait_model("probe default model")
            assert isinstance(default_wire_model, str) and default_wire_model

            # Wrong guard fails closed without mutating
            wrong_guard = invoke(
                "runtime", "model", "set", "--socket", str(sock), "--expect", "sonnet", "--model", "haiku"
            )
            assert wrong_guard.returncode != 0 and "current model changed" in wrong_guard.stderr, (
                wrong_guard.returncode,
                wrong_guard.stderr,
            )

            # Invalid model name fails closed before touching state
            bad_model = invoke(
                "runtime", "model", "set", "--socket", str(sock), "--expect-default", "--model", "bad model"
            )
            assert bad_model.returncode != 0 and "invalid model name" in bad_model.stderr, (
                bad_model.returncode,
                bad_model.stderr,
            )

            # Guarded switch from default -> haiku
            sw1 = invoke(
                "runtime", "model", "set", "--socket", str(sock), "--expect-default", "--model", "haiku"
            )
            assert sw1.returncode == 0, (sw1.returncode, sw1.stderr, sw1.stdout)
            sw1_rec = json.loads(sw1.stdout)
            assert sw1_rec["meta"] == {
                "harness": "claude",
                "namespace": "runtime", "binding": "model.set",
                "implementation": "inspector",
                "outcome": "confirmed",
            }
            assert sw1_rec["result"] == {
                "effective": "haiku",
                "configured": None,
                "session_override": "haiku",
                "previous_effective": None,
                "source": "session_override",
                "persisted": False,
                "turn_active": False,
            }

            # Readback confirms exact state
            after1 = json.loads(invoke("runtime", "inspect", "model", "--socket", str(sock)).stdout)["result"]
            assert after1["effective"] == "haiku"
            assert after1["configured"] is None
            assert after1["session_override"] == "haiku"
            assert after1["source"] == "session_override"

            # Observable wire effect: next turn actually uses haiku!
            haiku_wire = send_and_wait_model("probe haiku model")
            assert "haiku" in haiku_wire.lower(), haiku_wire
            assert not (config / "settings.json").exists(), "in-session switch must not persist settings.json"

            # Guarded switch to full model ID
            full_id = "claude-sonnet-4-6"
            sw2 = invoke(
                "runtime", "model", "set", "--socket", str(sock), "--expect", "haiku", "--model", full_id
            )
            assert sw2.returncode == 0, (sw2.returncode, sw2.stderr)
            sw2_res = json.loads(sw2.stdout)["result"]
            assert sw2_res["effective"] == full_id
            assert sw2_res["previous_effective"] == "haiku"
            assert sw2_res["persisted"] is False
            assert send_and_wait_model("probe full id") == full_id

            # Reject switch while a turn is active
            held_entered.clear()
            held_release.clear()
            hold_next.set()
            sent = invoke("runtime", "send", "--socket", str(sock), "--text", "hold during turn")
            assert sent.returncode == 0, sent.stderr
            # Keep reading the PTY so a full output buffer cannot stall the TUI.
            deadline = time.monotonic() + 10
            while not held_entered.is_set() and time.monotonic() < deadline:
                drain()
                assert proc.poll() is None, "claude exited before the held turn"
            assert held_entered.is_set(), "expected mock server to hold turn"
            drain(0.1)
            busy_insp = json.loads(invoke("runtime", "inspect", "model", "--socket", str(sock)).stdout)["result"]
            assert busy_insp["turn_active"] is True
            busy_sw = invoke(
                "runtime", "model", "set", "--socket", str(sock), "--expect", full_id, "--model", "haiku"
            )
            assert busy_sw.returncode != 0 and "idle" in busy_sw.stderr, (
                busy_sw.returncode,
                busy_sw.stderr,
            )
            held_release.set()
            deadline = time.monotonic() + 10.0
            while time.monotonic() < deadline:
                drain()
                current = invoke("runtime", "inspect", "model", "--socket", str(sock))
                assert current.returncode == 0, current.stderr
                st = json.loads(current.stdout)["result"]
                if not st["turn_active"]:
                    break
            assert st["effective"] == full_id

            # Guarded clear restores default
            cleared = invoke("runtime", "model", "set", "--socket", str(sock), "--expect", full_id, "--clear")
            assert cleared.returncode == 0, (cleared.returncode, cleared.stderr)
            cleared_res = json.loads(cleared.stdout)["result"]
            assert cleared_res["effective"] is None
            assert cleared_res["session_override"] is None
            assert cleared_res["previous_effective"] == full_id
            assert cleared_res["source"] == "default"
            assert cleared_res["persisted"] is False
            assert send_and_wait_model("probe restored default") == default_wire_model
            assert not (config / "settings.json").exists()
        finally:
            held_release.set()
            close()

        # Dead socket fails closed
        assert invoke("runtime", "inspect", "model", "--socket", str(sock)).returncode != 0


def run_settings_non_persistence(port: int) -> None:
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-model-set-") as tmp:
        home = Path(tmp).resolve()
        os.chmod(home, 0o700)
        config = home / ".claude"
        config.mkdir()
        sock = home / "model.sock"

        _, invoke, _, wait_ready, send_and_wait_model, close, _ = launch_claude(
            home, config, sock, port, settings={"model": "sonnet"}
        )
        settings_before = (config / "settings.json").read_text()
        try:
            wait_ready()
            st = json.loads(invoke("runtime", "inspect", "model", "--socket", str(sock)).stdout)["result"]
            assert st["effective"] == "sonnet"
            assert st["configured"] == "sonnet"
            assert st["session_override"] is None
            assert st["source"] == "configured"
            assert st["settings_model"] == "sonnet"
            assert st["initial_layer"] == "project_settings"

            assert "sonnet" in send_and_wait_model("probe settings sonnet").lower()

            # Override in session without touching settings.json
            sw = invoke(
                "runtime", "model", "set", "--socket", str(sock), "--expect", "sonnet", "--model", "haiku"
            )
            assert sw.returncode == 0, (sw.returncode, sw.stderr)
            sw_res = json.loads(sw.stdout)["result"]
            assert sw_res["effective"] == "haiku"
            assert sw_res["configured"] == "sonnet"
            assert sw_res["session_override"] == "haiku"
            assert sw_res["persisted"] is False
            assert "haiku" in send_and_wait_model("probe override haiku").lower()
            assert (config / "settings.json").read_text() == settings_before

            # Clear restores settings-configured sonnet
            clr = invoke("runtime", "model", "set", "--socket", str(sock), "--expect", "haiku", "--clear")
            assert clr.returncode == 0, (clr.returncode, clr.stderr)
            clr_res = json.loads(clr.stdout)["result"]
            assert clr_res["effective"] == "sonnet"
            assert clr_res["configured"] == "sonnet"
            assert clr_res["session_override"] is None
            assert clr_res["source"] == "configured"
            assert "sonnet" in send_and_wait_model("probe restored sonnet").lower()
            assert (config / "settings.json").read_text() == settings_before
        finally:
            close()


def run_cli_flag_inspection(port: int) -> None:
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-model-cli-") as tmp:
        home = Path(tmp).resolve()
        os.chmod(home, 0o700)
        config = home / ".claude"
        config.mkdir()
        sock = home / "model.sock"

        _, invoke, _, wait_ready, _, close, _ = launch_claude(
            home, config, sock, port, extra_args=["--model", "haiku"]
        )
        try:
            wait_ready()
            st = json.loads(invoke("runtime", "inspect", "model", "--socket", str(sock)).stdout)["result"]
            assert st["effective"] == "haiku"
            assert st["configured"] == "haiku"
            assert st["session_override"] is None
            assert st["source"] == "configured"
            assert st["settings_model"] is None
            assert st["initial_layer"] == "cli"
        finally:
            close()


with ThreadingHTTPServer(("127.0.0.1", 0), ModelMessages) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        run_default_and_switching(server.server_port)
        run_settings_non_persistence(server.server_port)
        run_cli_flag_inspection(server.server_port)
        print("Interactive model inspection and guarded in-session switching verified.")
    finally:
        held_release.set()
        server.shutdown()
