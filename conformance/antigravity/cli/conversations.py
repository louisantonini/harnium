"""Compare the CLI projection to the native listing under an empty home."""

MEMBERS = ["session.conversations.list"]

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

cli = [sys.argv[1], "antigravity", f"--trace={sys.argv[2]}", "cli"]
with tempfile.TemporaryDirectory() as work:
    home = Path(work).resolve()
    env = dict(PATH=os.environ["PATH"], HOME=str(home), XDG_CONFIG_HOME=str(home),
               XDG_CACHE_HOME=str(home), BROWSER="/usr/bin/false")

    def read(command):
        return subprocess.check_output(command, cwd=home, env=env, stdin=subprocess.DEVNULL,
                                       timeout=15, text=True, stderr=subprocess.PIPE)

    for limit in (1, 0):
        args = ["conversations", "list", "--limit", str(limit)]
        native = read(["agy", *args])
        result = json.loads(read([*cli, *args]))["result"]
        assert result["scope"] == "account_wide" and not result["project_scoped"]
        assert result["source"] == "native_cli"
        assert result["limit"] == limit and result["all"] == (limit == 0)
        assert result["output"] == native
        assert result["lines"] == [line for line in native.splitlines() if line.strip()]
