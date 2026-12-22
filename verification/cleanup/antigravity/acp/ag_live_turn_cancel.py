"""Check disposable ACP child and workspace lifetime on turn cancel via SIGINT."""
MEMBERS = ["acp.turn.cancel"]
REQUIRES = ["account"]

import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time

from verification.fixtures.antigravity.context_fixture import child, wait_for_exit
from verification.fixtures.filesystem_fixture import snapshot

cli = [Path(sys.argv[1]).resolve(), "antigravity", f"--trace={Path(sys.argv[2]).resolve()}"]
with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    project = root / "project"
    project.mkdir()
    before = snapshot(project)
    env = dict(os.environ, TMPDIR=str(root), BROWSER="/usr/bin/false")
    with subprocess.Popen([*cli, "acp", "turn", "start", "--model", "gemini-4-hydrogen", "--effort", "low",
                           "--cancel-grace-ms", "2000", "--text", "Count from 1 to 50. No tools.",
                           "--project", project],
                          env=env, cwd=root, stdin=subprocess.DEVNULL,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
        try:
            pid = child(proc, " acp")
            time.sleep(2.5)
            proc.send_signal(signal.SIGINT)
            proc.communicate(timeout=30)
        finally:
            if proc.poll() is None:
                proc.kill()
    wait_for_exit(pid)
    assert not list(root.glob("harnctl-acp-*"))
    assert snapshot(project) == before
