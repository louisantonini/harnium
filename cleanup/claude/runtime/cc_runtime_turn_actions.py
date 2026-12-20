"""prompt.submit, prompt.queue, turn.steer, and turn.cancel leave no active turn or queue on fresh launch."""
MEMBERS = ["prompt.submit", "prompt.queue", "turn.cancel", "turn.steer"]

from contextlib import contextmanager
import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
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
import threading
import time
from fixture import harnctl

REVISION = os.environ["HARNCTL_TARGET_REVISION"]


def drain(master: int):
    while True:
        r, _, _ = select.select([master], [], [], 0)
        if not r:
            break
        try:
            os.read(master, 4096)
        except OSError:
            break


@contextmanager
def hold_server():
    release = threading.Event()

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            length = int(self.headers.get("Content-Length", "0"))
            if length:
                self.rfile.read(length)
            release.wait(timeout=15)
            self.send_response(500)
            self.end_headers()

        def log_message(self, *args):
            pass

    srv = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    t = threading.Thread(target=srv.serve_forever, daemon=True)
    t.start()
    try:
        yield f"http://127.0.0.1:{srv.server_port}", release
    finally:
        release.set()
        srv.shutdown()
        srv.server_close()


@contextmanager
def launch_tui(home: Path, env: dict, sock: Path):
    master, slave = pty.openpty()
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
    try:
        deadline = time.monotonic() + 20.0
        while time.monotonic() < deadline:
            assert proc.poll() is None, f"claude exited early: {proc.returncode}"
            drain(master)
            if sock.exists():
                res = subprocess.run(
                    [*harnctl, "runtime", "inspect", "draft", "--socket", str(sock)],
                    cwd=home,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    timeout=5,
                    text=True,
                )
                if res.returncode == 0:
                    break
            time.sleep(0.05)
        else:
            raise TimeoutError("inspect socket did not become ready")

        def invoke(*args):
            for _ in range(5):
                drain(master)
                res = subprocess.run(
                    [*harnctl, *args],
                    cwd=home,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    timeout=10,
                    text=True,
                )
                if res.returncode == 0:
                    return json.loads(res.stdout)["result"]
                if "Resource temporarily unavailable" not in res.stderr:
                    break
                time.sleep(0.1)
            raise AssertionError((args, res.stderr))

        yield proc, invoke
    finally:
        if proc.poll() is None:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.wait(timeout=5)
        os.close(master)


def run_check():
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-cu-") as tmp:
        os.chmod(tmp, 0o700)
        root = Path(tmp).resolve()
        home = root / "home"
        config = root / "config"
        home.mkdir(mode=0o700)
        config.mkdir(mode=0o700)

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

        with hold_server() as (base_url, release):
            env = dict(
                PATH=os.environ["PATH"],
                HOME=str(home),
                TMPDIR=str(home),
                CLAUDE_CONFIG_DIR=str(config),
                ANTHROPIC_AUTH_TOKEN="local-test",
                ANTHROPIC_BASE_URL=base_url,
                DISABLE_AUTOUPDATER="1",
                CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
                TERM="xterm-256color",
            )
            sock = root / "s1.sock"
            with launch_tui(home, env, sock) as (proc, inv):
                inv("runtime", "send", "--socket", str(sock), "--text", "hello")
                deadline = time.monotonic() + 5.0
                active = None
                while time.monotonic() < deadline:
                    active = inv("runtime", "inspect", "turn.active", "--socket", str(sock))
                    if active.get("active"):
                        break
                    time.sleep(0.05)
                assert active and active.get("active"), active
                gen = active["generation"]

                inv("runtime", "queue", "submit", "--socket", str(sock), "--text", "queued")
                inv("runtime", "turn", "steer", "--socket", str(sock), "--text", "steer")
                time.sleep(0.2)
                for _ in range(3):
                    gen = inv("runtime", "inspect", "turn.active", "--socket", str(sock))["generation"]
                    res = subprocess.run(
                        [*harnctl, "runtime", "turn", "cancel", "--socket", str(sock), "--generation", str(gen)],
                        cwd=home,
                        env=env,
                        stdin=subprocess.DEVNULL,
                        capture_output=True,
                        timeout=10,
                        text=True,
                    )
                    if res.returncode == 0:
                        break
                    time.sleep(0.1)
                else:
                    raise AssertionError(res.stderr)

                after = inv("runtime", "inspect", "turn.active", "--socket", str(sock))
                assert not after.get("active"), after
                assert proc.poll() is None

        with launch_tui(home, env, root / "s2.sock") as (proc2, inv2):
            a2 = inv2("runtime", "inspect", "turn.active", "--socket", str(root / "s2.sock"))
            assert not a2.get("active"), a2
            q2 = inv2("runtime", "inspect", "queue", "--socket", str(root / "s2.sock"))
            assert q2.get("count", 0) == 0, q2


run_check()
