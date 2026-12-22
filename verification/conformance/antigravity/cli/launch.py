"""Installed AGY handoff checks under an empty home, without account access."""

MEMBERS = ['launch.acp', 'launch.interactive', 'session.remote-control.status']

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from verification.fixtures.antigravity.handoff import acp, terminal

binary = Path(sys.argv[1]).resolve()
cli = [binary, "antigravity", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]
with tempfile.TemporaryDirectory() as home:
    env = dict(PATH=os.environ["PATH"], HOME=home, XDG_CONFIG_HOME=home, XDG_CACHE_HOME=home,
               BROWSER="/usr/bin/false", TERM="xterm-256color")
    status = subprocess.run([*cli, "cli", "remote-control", "status"], cwd=home, env=env,
                            stdin=subprocess.DEVNULL, capture_output=True, timeout=15)
    assert status.returncode == 0, status.stderr
    observed = json.loads(status.stdout)["result"]
    native = subprocess.run(["agy", "remote-control", "status"], cwd=home, env=env, stdin=subprocess.DEVNULL,
                            capture_output=True, check=True, timeout=15, text=True)
    assert observed["output"] == native.stdout
    assert f"Daemon status: {observed['daemon_status']}" in native.stdout.splitlines()
    with acp(cli, env, home) as proc:
        assert proc.poll() is None
    with terminal(cli, env, home) as proc:
        assert proc.poll() is None
print("AGY isolated PTY, ACP handoff and daemon status passed.")
