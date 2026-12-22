"""Disposable native processes for launch and discovery checks."""
from contextlib import contextmanager
import json
import os
import pty
import select
import signal
import subprocess
import time
import threading

REVISION = os.environ["HARNCTL_TARGET_REVISION"]


@contextmanager
def acp(cli, env, home):
    request = dict(jsonrpc="2.0", id=1, method="initialize",
                   params=dict(protocolVersion=1, clientCapabilities={}))
    with subprocess.Popen([*cli, "cli", "acp"], env=env, cwd=home, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE, start_new_session=True) as proc:
        try:
            proc.stdin.write((json.dumps(request) + "\n").encode())
            proc.stdin.flush()
            assert select.select([proc.stdout], [], [], 10)[0]
            response = json.loads(proc.stdout.readline())
            assert response["id"] == 1
            assert response["result"]["agentInfo"]["version"] == REVISION
            yield proc
        finally:
            proc.kill()


@contextmanager
def terminal(cli, env, home, *args):
    master, slave = pty.openpty()
    proc = subprocess.Popen([*cli, "cli", "launch", *args], env=env, cwd=home, stdin=slave, stdout=slave,
                            stderr=slave, start_new_session=True)
    os.close(slave)
    try:
        deadline = time.monotonic() + 10
        output = b""
        while time.monotonic() < deadline and proc.poll() is None:
            if select.select([master], [], [], 0.1)[0]:
                output += os.read(master, 8192)
                if b"antigravity" in output.lower():
                    break
        assert proc.poll() is None and b"antigravity" in output.lower(), "expected Antigravity TUI"
        def drain():
            try:
                while os.read(master, 8192):
                    pass
            except OSError:
                pass
        reader = threading.Thread(target=drain, daemon=True)
        reader.start()
        yield proc
    finally:
        if proc.poll() is None:
            os.killpg(proc.pid, signal.SIGKILL)
        os.close(master)
        proc.wait(timeout=5)
