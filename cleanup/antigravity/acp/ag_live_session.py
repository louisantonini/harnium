"""Check disposable ACP child and workspace lifetime for session set-model and session fork."""
MEMBERS = ["acp.session.set-model", "acp.session.fork"]
REQUIRES = ["account"]

import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile

from context_fixture import child, wait_for_exit
from filesystem_fixture import snapshot

cli = [Path(sys.argv[1]).resolve(), "antigravity", f"--trace={Path(sys.argv[2]).resolve()}"]
with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    project = root / "project"
    project.mkdir()
    before = snapshot(project)
    env = dict(os.environ, TMPDIR=str(root), BROWSER="/usr/bin/false")
    raw = subprocess.check_output(
        [*cli, "acp", "turn", "start", "--model", "gemini-4-hydrogen", "--effort", "low",
         "--text", "Reply OK. No tools.", "--project", project],
        env=env, cwd=root, timeout=50,
    )
    sid = json.loads(raw)["result"]["session_id"]

    for subcmd in (
        ["acp", "session", "set-model", "--session", sid, "--model", "gemini-4-hydrogen-low"],
        ["acp", "session", "fork", "--session", sid],
    ):
        for sig in (signal.SIGTERM, signal.SIGKILL, None):
            with subprocess.Popen([*cli, *subcmd, "--project", project],
                                  env=env, cwd=root, stdin=subprocess.DEVNULL,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
                try:
                    pid = child(proc, " acp")
                    if sig:
                        proc.send_signal(sig)
                    out, err = proc.communicate(timeout=50)
                    assert proc.returncode == (-sig if sig else 0), err
                    if not sig:
                        assert json.loads(out)["result"]
                finally:
                    if proc.poll() is None:
                        proc.kill()
            wait_for_exit(pid)
            assert not list(root.glob("harnctl-acp-*"))
            assert snapshot(project) == before
