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
    env = dict(os.environ, BROWSER="/usr/bin/false")
    native = subprocess.run(["agy", "usage"], cwd=root, env=env,
                            stdin=subprocess.DEVNULL, capture_output=True, text=True, check=True, timeout=30)
    usage = subprocess.run([*cli, "cli", "usage"], cwd=root, env=env,
                           stdin=subprocess.DEVNULL, capture_output=True, text=True, check=True, timeout=30)
    result = json.loads(usage.stdout)["result"]
    assert result["output"] == native.stdout
    expected = []
    for line in native.stdout.splitlines():
        if not line:
            continue
        group, window, remaining, reset_at = line.split("\t")
        pct = int(remaining[:-1]) if remaining.endswith("%") else None
        expected.append((group, window, remaining, pct, reset_at or None))
    limits = result["limits"]
    assert len(limits) == len(expected)
    for row, (group, window, remaining, pct, reset_at) in zip(limits, expected):
        assert (row["group"], row["window"], row["reset_at"]) == (group, window, reset_at)
        assert row["remaining"] == remaining
        if pct is None:
            assert row["remaining_percent"] is None
        else:
            assert 0 <= row["remaining_percent"] <= 100 and abs(row["remaining_percent"] - pct) <= 1
    printed = subprocess.run(
        [*cli, "cli", "print", "--text", "Reply exactly HARNCTL_PRINT, no tools.", "--timeout", "40s", "--output-format", "text"],
        cwd=root, env=dict(os.environ, BROWSER="/usr/bin/false"),
        stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60,
    )
    assert printed.returncode == 0, printed.stderr
    assert printed.stdout.strip() == "HARNCTL_PRINT", repr(printed.stdout)
