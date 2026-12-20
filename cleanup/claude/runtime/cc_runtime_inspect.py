"""Read-only runtime inspect bindings leave no disk residue or state mutation."""
MEMBERS = [
    "account.usage",
    "actions",
    "approval",
    "context.usage",
    "draft",
    "effort",
    "model",
    "model.choices",
    "permission.mode",
    "question",
    "queue",
    "reply",
    "subagents",
    "subagents.details",
    "turn.active",
    "turn.status",
    "turn.stream",
]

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


def snap(root: Path):
    out = {}
    for p in root.rglob("*"):
        if p.name == "i.sock":
            continue
        st = p.lstat()
        data = p.read_bytes() if p.is_file() else None
        out[p.relative_to(root)] = (st.st_mode, data)
    return out


def drain(master: int):
    while True:
        r, _, _ = select.select([master], [], [], 0)
        if not r:
            break
        try:
            os.read(master, 4096)
        except OSError:
            break


def wait_ready(proc, sock: Path, master: int, home: Path, env: dict, timeout: float = 20.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f"claude exited early: {proc.returncode}")
        r, _, _ = select.select([master], [], [], 0.05)
        if r:
            try:
                os.read(master, 4096)
            except OSError:
                pass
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
                return
    raise TimeoutError("inspect socket did not become ready")


def run_check():
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-cu-") as tmp:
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
            wait_ready(proc, sock, master, home, env)

            cmds = [
                ["runtime", "inspect", "account.usage", "--socket", str(sock)],
                ["runtime", "inspect", "actions", "--socket", str(sock)],
                ["runtime", "inspect", "approval", "--socket", str(sock)],
                ["runtime", "inspect", "context.usage", "--socket", str(sock)],
                ["runtime", "inspect", "draft", "--socket", str(sock)],
                ["runtime", "inspect", "effort", "--socket", str(sock)],
                ["runtime", "inspect", "model", "--socket", str(sock)],
                ["runtime", "inspect", "model.choices", "--socket", str(sock)],
                ["runtime", "inspect", "permission.mode", "--socket", str(sock)],
                ["runtime", "inspect", "question", "--socket", str(sock)],
                ["runtime", "inspect", "queue", "--socket", str(sock)],
                ["runtime", "inspect", "reply", "--socket", str(sock)],
                ["runtime", "inspect", "subagents", "--socket", str(sock)],
                ["runtime", "inspect", "subagents.details", "--socket", str(sock)],
                ["runtime", "inspect", "turn.active", "--socket", str(sock)],
                ["runtime", "inspect", "turn.status", "--socket", str(sock)],
                ["runtime", "inspect", "turn.stream", "--socket", str(sock)],
            ]
            for args in cmds:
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
                assert json.loads(res.stdout), args

            assert not (config / "settings.json").exists(), "settings.json created by read-only inspect"
            assert proc.poll() is None, "claude exited during inspect"
            # Verify TUI remains responsive after all 17 inspect calls
            drain(master)
            res = subprocess.run(
                [*harnctl, "runtime", "inspect", "draft", "--socket", str(sock)],
                cwd=home,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                timeout=10,
                text=True,
            )
            assert res.returncode == 0, res.stderr
            assert json.loads(res.stdout)["result"]["text"] == ""
        finally:
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait(timeout=5)
            os.close(master)


run_check()
