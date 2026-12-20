"""Opt-in authenticated AGY checks. Creates conversations and uses model quota."""

MEMBERS = ['account.usage', 'launch.print']
REQUIRES = ["account"]

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

cli = [Path(sys.argv[1]).resolve(), "antigravity", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]
with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    usage = subprocess.run([*cli, "cli", "usage"], cwd=root, env=dict(os.environ, BROWSER="/usr/bin/false"),
                           stdin=subprocess.DEVNULL, capture_output=True, check=True, timeout=30)
    limits = json.loads(usage.stdout)["result"]["limits"]
    assert limits and all(0 <= row["remaining_percent"] <= 100 for row in limits)
    printed = subprocess.run(
        [*cli, "cli", "print", "--text", "Reply exactly HARNCTL_PRINT, no tools.", "--timeout", "40s", "--output-format", "text"],
        cwd=root, env=dict(os.environ, BROWSER="/usr/bin/false"),
        stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60,
    )
    assert printed.returncode == 0, printed.stderr
    assert printed.stdout.strip() == "HARNCTL_PRINT", repr(printed.stdout)
