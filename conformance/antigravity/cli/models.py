"""Authenticated read-only model discovery without a model turn."""

MEMBERS = ["models.list"]
REQUIRES = ["account"]

import os
import subprocess
import sys
import tempfile

cli = [sys.argv[1], "antigravity", f"--trace={sys.argv[2]}", "cli", "model", "list"]
with tempfile.TemporaryDirectory() as work:
    def models(command):
        output = subprocess.check_output(command, env=dict(os.environ, BROWSER="/usr/bin/false"),
                                         stdin=subprocess.DEVNULL, stderr=subprocess.PIPE,
                                         timeout=30, cwd=work, text=True)
        return set(output.splitlines())

    actual = models(cli)
    assert actual and actual == models(["agy", "models"])
