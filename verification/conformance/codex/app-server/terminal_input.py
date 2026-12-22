"""Submit to one of two ordinary terminals sharing a disposable Codex home."""

MEMBERS = ["protocol.turn.start", "session.thread.resume"]

import fcntl
import json
import os
from pathlib import Path
import pty
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time

from verification.fixtures.codex.codex_fixture import CodexFixture

binary = Path(sys.argv[1]).resolve()
trace = [f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else []


def terminal(fixture, prompt):
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 38, 115, 0, 0))

    def attach():
        os.setsid()
        fcntl.ioctl(slave, termios.TIOCSCTTY, 0)

    proc = subprocess.Popen(["codex", prompt], stdin=slave, stdout=slave, stderr=slave,
                            env=dict(fixture.env, TERM="xterm-256color"), cwd=fixture.project, preexec_fn=attach)
    os.close(slave)
    output = bytearray()

    def drain():
        try:
            while data := os.read(master, 8192):
                output.extend(data)
                if b"\x1b[6n" in data:
                    os.write(master, b"\x1b[1;1R")
        except OSError:
            pass

    threading.Thread(target=drain, daemon=True).start()
    return proc, master, output


# Keep the managed daemon's Unix socket below the platform path limit.
tempfile.tempdir = "/tmp"
with CodexFixture() as fixture:
    home = fixture.codex_home
    socket = home / "app-server-control/app-server-control.sock"
    terminals = []
    try:
        for index in range(2):
            terminals.append(terminal(fixture, f"terminal-seed-{index}"))
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline:
            if all(b"local-ok" in output for _, _, output in terminals):
                break
            time.sleep(.1)
        else:
            raise AssertionError("both isolated terminals must complete their seed turns")

        # Known seed input identifies the fixture target, independently of terminal start order.
        paths = list((home / "sessions").rglob("rollout-*.jsonl"))
        target, = [path for path in paths if "terminal-seed-0" in path.read_text()]
        threads = {path: json.loads(path.read_text().splitlines()[0])["payload"]["id"] for path in paths}
        thread = threads[target]
        # Both lock files belong to the shared server, so the owner cannot select a terminal.
        daemon = str(json.loads((home / "app-server-daemon/daemon.pid").read_text())["pid"])
        for path, tid in threads.items():
            if "terminal-seed-" in path.read_text():
                lock = home / "thread-writer-locks" / f"{tid}.lock"
                holders = subprocess.check_output(["lsof", "-t", str(lock)], text=True).splitlines()
                assert holders == [daemon], (holders, daemon)
                owner = fixture.run_cmd([binary, "codex", "process", "thread", "writer",
                                         "--codex-home", home, "--thread", tid])
                assert owner.returncode == 0, owner.stderr
                assert json.loads(owner.stdout)["result"]["holder_pids"] == [int(daemon)]
        marker = "TERMINAL_INPUT_PROBE"
        read = fixture.run_cmd([binary, "codex", *trace, "app-server", "thread", "settings",
                                "--socket", socket, "--thread", thread])
        assert read.returncode == 0, read.stderr
        settings = json.loads(read.stdout)["result"]
        assert settings["thread_id"] == thread and settings["subscription"]["unsubscribed"], settings
        assert settings["model"] == "gpt-5.4" and settings["model_provider"], settings
        assert settings["approval_policy"] and settings["sandbox"], settings
        resp = settings["response"]
        assert resp["thread"]["id"] == thread and resp["thread"]["ephemeral"] is False, resp["thread"]
        assert resp["thread"]["status"]["type"] == "idle", resp["thread"]
        assert resp["thread"]["canAcceptDirectInput"] is True, resp["thread"]
        assert resp["thread"]["path"] == str(target), (resp["thread"]["path"], target)
        for key in (
            "approvalsReviewer",
            "activePermissionProfile",
            "collaborationMode",
            "multiAgentMode",
            "disabledPluginIds",
            "instructionSources",
            "turnsBackwardsCursor",
            "itemsBackwardsCursor",
            "itemsRevision",
        ):
            assert key in resp, (key, resp)
        assert resp["model"] == settings["model"], resp
        assert resp["modelProvider"] == settings["model_provider"], resp
        assert resp["approvalPolicy"] == settings["approval_policy"], resp
        assert resp["sandbox"] == settings["sandbox"], resp
        result = fixture.run_cmd([binary, "codex", *trace, "app-server", "turn", "start",
                                  "--socket", socket, "--thread", thread, marker])
        assert result.returncode == 0, result.stderr
        turn_body = json.loads(result.stdout)["result"]
        assert turn_body["response"]["turn"]["id"] == turn_body["turn_id"], turn_body
        assert turn_body["response"]["turn"]["status"] == "inProgress", turn_body
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline and marker.encode() not in terminals[0][2]:
            time.sleep(.1)
        assert [marker.encode() in out for _, _, out in terminals] == [True, False]
        assert all(proc.poll() is None for proc, _, _ in terminals)
    finally:
        for proc, master, _ in terminals:
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGKILL)
            proc.wait(timeout=5)
            os.close(master)
        fixture.run_cmd(["codex", "app-server", "daemon", "stop"])
        # The managed updater outlives daemon stop. Match only this disposable installation.
        rows = subprocess.check_output(["ps", "-Ao", "pid=,command="], text=True)
        for row in rows.splitlines():
            fields = row.split(None, 1)
            if len(fields) != 2:
                continue
            pid, command = fields
            if command.startswith(str(home / "packages") + "/") and command.endswith(" daemon pid-update-loop"):
                os.kill(int(pid), signal.SIGTERM)
