"""Check disposable ACP child and workspace lifetime for acp permission prompt."""
MEMBERS = ["acp.permission.prompt"]
REQUIRES = ["account"]

import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile

from verification.fixtures.antigravity.context_fixture import child, wait_for_exit
from verification.fixtures.filesystem_fixture import snapshot

cli = [Path(sys.argv[1]).resolve(), "antigravity", f"--trace={Path(sys.argv[2]).resolve()}"]
with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    project = root / "project"
    project.mkdir()
    before = snapshot(project)
    env = dict(os.environ, TMPDIR=str(root), BROWSER="/usr/bin/false")
    for sig in (signal.SIGTERM, signal.SIGKILL, None):
        with subprocess.Popen([*cli, "acp", "permission", "prompt", "--timeout-ms", "5000",
                               "--text", "Reply OK. No tools.", "--project", project],
                              env=env, cwd=root, stdin=subprocess.DEVNULL,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
            try:
                pid = child(proc, " acp")
                if sig:
                    proc.send_signal(sig)
                out, err = proc.communicate(timeout=80)
                assert proc.returncode == (-sig if sig else 0), err
                if not sig:
                    assert any(json.loads(line) for line in out.decode().splitlines() if line.strip())
            finally:
                if proc.poll() is None:
                    proc.kill()
        wait_for_exit(pid)
        assert not list(root.glob("harnctl-acp-*"))
        assert snapshot(project) == before
