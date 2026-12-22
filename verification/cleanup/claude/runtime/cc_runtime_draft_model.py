"""Draft mutations and model.set stay in-session without persisting to disk or leaking to fresh launches."""
MEMBERS = ["draft.edit", "draft.cursor", "draft.insert", "model.set"]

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
from verification.fixtures.claude.fixture import harnctl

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

        with launch_tui(home, env, root / "s1.sock") as (proc1, inv1):
            inv1("runtime", "draft", "edit", "--socket", str(root / "s1.sock"), "--text", "hello world")
            inv1(
                "runtime",
                "draft",
                "cursor",
                "--socket",
                str(root / "s1.sock"),
                "--offset",
                "5",
                "--expect",
                "hello world",
                "--expect-cursor",
                "11",
            )
            inv1(
                "runtime",
                "draft",
                "insert",
                "--socket",
                str(root / "s1.sock"),
                "--text",
                " there",
                "--expect",
                "hello world",
                "--expect-cursor",
                "5",
            )
            d1 = inv1("runtime", "inspect", "draft", "--socket", str(root / "s1.sock"))
            assert d1["text"] == "hello there world", d1

            m0 = inv1("runtime", "inspect", "model", "--socket", str(root / "s1.sock"))
            inv1("runtime", "model", "set", "--socket", str(root / "s1.sock"), "--model", "haiku", "--expect-default")
            m1 = inv1("runtime", "inspect", "model", "--socket", str(root / "s1.sock"))
            assert m1 != m0, (m0, m1)
            assert not (config / "settings.json").exists(), "model.set persisted settings.json"
            assert proc1.poll() is None

        # Fresh launch in same home/config must not inherit draft or model override
        with launch_tui(home, env, root / "s2.sock") as (proc2, inv2):
            d2 = inv2("runtime", "inspect", "draft", "--socket", str(root / "s2.sock"))
            assert d2["text"] == "", d2
            m2 = inv2("runtime", "inspect", "model", "--socket", str(root / "s2.sock"))
            assert m2 == m0, (m0, m2)
            assert proc2.poll() is None


run_check()
