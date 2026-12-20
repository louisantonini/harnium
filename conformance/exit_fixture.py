"""Run an isolated interactive client and verify its exit independently of the signal receipt."""
import fcntl
import json
import os
import pty
import struct
import subprocess
import termios
import threading
import time


def check_exit(cli, project, env, sid, identify, extra=()):
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))

    def attach():
        os.setsid()
        fcntl.ioctl(slave, termios.TIOCSCTTY, 0)

    proc = subprocess.Popen([*cli, "cli", "launch", "--resume", sid, *extra], cwd=project, env=env,
                            stdin=slave, stdout=slave, stderr=slave, preexec_fn=attach)
    os.close(slave)

    def drain():
        try:
            while chunk := os.read(master, 8192):
                if b"\x1b[6n" in chunk:
                    os.write(master, b"\x1b[1;1R")
        except OSError:
            pass

    threading.Thread(target=drain, daemon=True).start()
    try:
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            options = identify(proc.pid)
            if options:
                break
            time.sleep(.2)
        else:
            raise AssertionError("no matching idle terminal")
        args = [*cli, "process", "instance", "terminate", "--project", project, "--session", sid, "--pid", str(proc.pid)]
        bad = subprocess.run([*args, *options[:-1], "999999999"], cwd=project, env=env, capture_output=True, timeout=10)
        assert bad.returncode and proc.poll() is None
        threading.Thread(target=proc.wait, daemon=True).start()
        result = json.loads(subprocess.check_output([*args, *options], cwd=project, env=env, timeout=12))["result"]
        assert result == dict(exited=True, pid=proc.pid, session_id=sid, signal="SIGTERM")
        assert proc.wait(timeout=2) in (0, 143)
        assert not identify(proc.pid)
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()
        os.close(master)
