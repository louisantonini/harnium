"""Disposable Claude terminals for registry and transcript verification."""

import errno
import fcntl
import os
from pathlib import Path
import pty
import select
import signal
import struct
import subprocess
import termios
import time


def start_pty(cmd, cwd: Path, env: dict):
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
    proc = subprocess.Popen(
        cmd,
        cwd=cwd,
        env=env,
        stdin=slave,
        stdout=slave,
        stderr=slave,
        start_new_session=True,
    )
    os.close(slave)
    return proc, master


def drain(master: int, duration: float = 0.1) -> None:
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


def stop_pty(proc, master: int) -> None:
    if proc is not None and proc.poll() is None:
        os.killpg(proc.pid, signal.SIGTERM)
        try:
            proc.wait(timeout=3)
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.wait(timeout=3)
    os.close(master)
