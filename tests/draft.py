"""Disposable Claude 2.1.332 macOS PTY integration test for draft inspection."""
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
import time
import threading
from http.server import ThreadingHTTPServer

sys.dont_write_bytecode = True
from fixture import Messages, requests

entered = threading.Event()
release = threading.Event()


class ControlledResponse(Messages):
    def do_POST(self):
        entered.set()
        if release.wait(timeout=15):
            super().do_POST()


sys.dont_write_bytecode = True
from fixture import binary, harnctl


def run_test(home: Path, port: int) -> None:
    config = home / ".claude"
    config.mkdir()
    sock = home / "draft.sock"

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

    assert caps["version_match"]
    assert caps["reference"]["draft"]["available"] is None
    assert invoke("inspect", "draft", "--socket", str(sock)).returncode != 0
    existing = home / "occupied"
    existing.write_text("unchanged")
    assert invoke("launch", "--inspect-socket", str(existing), "--", "--version").returncode != 0
    assert existing.read_text() == "unchanged"
    existing.unlink()
    unsafe = home / "shared"
    unsafe.mkdir()
    unsafe.chmod(0o755)
    assert invoke("launch", "--inspect-socket", str(unsafe / "test"), "--", "--version").returncode != 0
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
            [*harnctl, "launch", "--inspect-socket", str(sock)],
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

        def expect(text, cursor, timeout=5):
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                drain()
                assert proc.poll() is None, output[-250:]
                reply = invoke("inspect", "draft", "--socket", str(sock), timeout=5)
                if reply.returncode == 0:
                    state = json.loads(reply.stdout)["result"]
                    if state == {"text": text, "cursor_offset": cursor}:
                        return
            raise AssertionError((text, cursor, reply.stderr, reply.stdout))

        expect("", 0, timeout=12)
        marker = "draft-probe-42"
        os.write(master, marker.encode())
        expect(marker, len(marker))
        for _ in range(3):
            os.write(master, b"\x1b[D")
            drain()
        split = len(marker) - 3
        expect(marker, split)
        os.write(master, b"XY")
        edited = marker[:split] + "XY" + marker[split:]
        expect(edited, split + 2)
        os.write(master, b"\x01")
        expect(edited, 0)
        os.write(master, b"\x0b")
        expect("", 0)
        os.write(master, "café".encode())
        expect("café", 4)
        assert not entered.is_set()

        def read(operation):
            result = invoke("inspect", operation, "--socket", str(sock))
            assert result.returncode == 0, (operation, result.stderr)
            record=json.loads(result.stdout)
            assert record["meta"] == {"capability":operation,"implementation":"inspector","outcome":"observed"}
            return record["result"]

        actions = read("actions")["actions"]
        assert actions == sorted(set(actions))
        assert {"chat:submit", "chat:queueSubmit", "chat:sendNow"} <= set(actions)
        idle = {"query_active": False, "loading": False}
        instances = json.loads(invoke("instances", "--all").stdout)["result"]
        instance, = [item["id"] for item in instances if item.get("pid") == proc.pid]
        target = ["--instance", instance, "--socket", str(sock)]
        assert json.loads(invoke("inspect", "session", instance).stdout)["result"]["pid"] == proc.pid
        assert json.loads(invoke("inspect", "turn.status", *target).stdout)["result"] == idle
        assert invoke("inspect", "draft", "--socket", str(sock), "--instance", "unknown").returncode != 0
        connected = json.loads(invoke("capabilities", *target).stdout)["result"]
        assert connected["instance_id"] == instance
        assert connected["reference"]["draft"]["available"] is True
        assert read("turn.status") == idle
        assert read("queue") == {"messages": []}
        os.write(master, b"\r")
        deadline = time.monotonic() + 6
        while not entered.is_set() and time.monotonic() < deadline:
            drain()
        assert entered.is_set()
        assert read("turn.status") == {"query_active": True, "loading": True}
        os.write(master, b"second-probe")
        expect("second-probe", 12)
        os.write(master, b"\x18")
        drain(.1)
        os.write(master, b"\r")
        expect("", 0)
        assert read("queue") == {"messages": [{"text": "second-probe", "wait": True}]}
        release.set()
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            drain(.1)
            if len(requests) >= 2 and read("turn.status") == idle:
                break
        assert len(requests) >= 2 and "second-probe" in json.dumps(requests[1]["messages"])
        assert read("queue") == {"messages": []}
        assert read("turn.status") == idle
        print(f"Draft, {len(actions)} actions, queue and turn status verified.")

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
        os.close(master)
    assert invoke("inspect", "draft", "--socket", str(sock)).returncode != 0


with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-") as tmp, ThreadingHTTPServer(
    ("127.0.0.1", 0), ControlledResponse
) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        run_test(Path(tmp).resolve(), server.server_port)
    finally:
        release.set()
        server.shutdown()
