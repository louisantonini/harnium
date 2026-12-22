"""Shared PTY permission-mode inspection helper for Claude conformance checks."""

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
import tempfile
import termios
import time

from verification.fixtures.claude.fixture import harnctl

REVISION = os.environ["HARNCTL_TARGET_REVISION"]


def launch_and_inspect(extra_args=()):
    with tempfile.TemporaryDirectory(prefix="harnctl-perm-") as tmp:
        os.chmod(tmp, 0o700)
        root = Path(tmp).resolve()
        home = root / "home"
        config = root / "config"
        home.mkdir(mode=0o700)
        config.mkdir(mode=0o700)
        sock = root / "i.sock"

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

        env = dict(
            PATH=os.environ["PATH"],
            HOME=str(home),
            TMPDIR=str(home),
            CLAUDE_CONFIG_DIR=str(config),
            ANTHROPIC_AUTH_TOKEN="local-test",
            ANTHROPIC_BASE_URL="http://127.0.0.1:9",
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

        try:
            deadline = time.monotonic() + 15.0
            last = None
            while time.monotonic() < deadline:
                drain()
                assert proc.poll() is None, "claude exited early"
                last = invoke("runtime", "inspect", "draft", "--socket", str(sock), timeout=5.0)
                if last.returncode == 0:
                    break
            else:
                raise AssertionError(
                    ("timed out waiting for claude TUI", last.stderr if last else None)
                )

            first = invoke("runtime", "inspect", "permission.mode", "--socket", str(sock))
            assert first.returncode == 0, first.stderr
            first_doc = json.loads(first.stdout)

            # Second read confirms inspection is read-only and idempotent
            second = invoke("runtime", "inspect", "permission.mode", "--socket", str(sock))
            assert second.returncode == 0, second.stderr
            second_doc = json.loads(second.stdout)
            assert second_doc["result"] == first_doc["result"], (first_doc, second_doc)

            # Missing --socket fails closed
            missing = invoke("runtime", "inspect", "permission.mode")
            assert missing.returncode != 0

            return first_doc
        finally:
            try:
                os.killpg(proc.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(proc.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                proc.wait(timeout=5)
            os.close(master)


def assert_meta(doc):
    meta = doc["meta"]
    assert meta["harness"] == "claude", meta
    assert meta["binding"] == "permission.mode", meta
    assert meta["implementation"] == "inspector", meta
    assert meta["outcome"] == "observed", meta
