"""prompt.hold and prompt.hold.backspace intercepts clean up on timeout without harming TUI."""
MEMBERS = [
    "prompt.hold",
    "prompt.hold.backspace",
]

from contextlib import contextmanager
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
            assert res.returncode == 0, (args, res.stderr)
            return json.loads(res.stdout)["result"]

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

        sock = root / "s1.sock"
        with launch_tui(home, env, sock) as (proc, inv):
            for kind in ("turn", "queue", "subagents"):
                obs = subprocess.Popen(
                    [*harnctl, "runtime", "observe", kind, "--socket", str(sock)],
                    cwd=home,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                )
                try:
                    line = obs.stdout.readline()
                    assert line, f"no initial NDJSON line from observe {kind}"
                    json.loads(line)
                finally:
                    obs.stdout.close()
                    obs.terminate()
                    obs.wait(timeout=5)
                assert proc.poll() is None

            inv("runtime", "draft", "edit", "--socket", str(sock), "--text", "holdme")
            for sub in ("enter", "backspace"):
                held = subprocess.Popen(
                    [
                        *harnctl,
                        "runtime",
                        "intercept",
                        sub,
                        "--socket",
                        str(sock),
                        "--expect",
                        "holdme",
                        "--timeout-ms",
                        "300",
                    ],
                    cwd=home,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                )
                held.wait(timeout=5)
                assert proc.poll() is None
                d = inv("runtime", "inspect", "draft", "--socket", str(sock))
                assert d["text"] == "holdme", d

        with launch_tui(home, env, root / "s2.sock") as (proc2, inv2):
            d2 = inv2("runtime", "inspect", "draft", "--socket", str(root / "s2.sock"))
            assert d2["text"] == "", d2
            assert proc2.poll() is None


run_check()
