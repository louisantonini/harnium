"""Installed AGY handoff checks under an empty home, without account access."""

MEMBERS = ['instance.terminal.list']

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
    # The updater briefly appears as a second AGY process in this workspace.
    env = dict(PATH=os.environ["PATH"], HOME=home, XDG_CONFIG_HOME=home, XDG_CACHE_HOME=home,
               AGY_CLI_DISABLE_AUTO_UPDATE="true", BROWSER="/usr/bin/false", TERM="xterm-256color")
    def invoke(*args):
        return subprocess.run([*cli, *args], env=env, cwd=home, capture_output=True, timeout=15)

    def terminals(path):
        result = invoke("process", "instance", "list", "--project", path)
        assert result.returncode == 0, result.stderr
        return json.loads(result.stdout)["result"]["instances"]

    assert not terminals(home)
    with acp(cli, env, home) as proc:
        assert terminals(home) == [dict(pid=proc.pid, project=str(Path(home).resolve()),
                                        terminal=None, attachable=False, conversation_ids=[])]
    with terminal(cli, env, home) as proc:
        rows = terminals(home)
        assert len(rows) == 1 and rows[0]["pid"] == proc.pid and not rows[0]["attachable"], rows
        assert rows[0]["project"] == str(Path(home).resolve())
        assert rows[0]["conversation_ids"] == []
        child = Path(home) / "nested"
        child.mkdir()
        assert not terminals(child)
    assert not terminals(home)
