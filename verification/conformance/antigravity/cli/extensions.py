"""Native agent discovery and plugin validation in a disposable AGY home."""

MEMBERS = ["extensions.agent.list", "extensions.plugin.list", "extensions.plugin.validate"]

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

    def invoke(*args, expected=0):
        proc = subprocess.run([*cli, *args], env=env, cwd=home, stdin=subprocess.DEVNULL,
                              capture_output=True, text=True, timeout=15)
        assert proc.returncode == expected, (args, proc.returncode, proc.stderr)
        return proc.stdout

    assert not invoke("agent", "list").strip()
    agent = home / ".gemini/agents/probe.md"
    agent.parent.mkdir(parents=True, exist_ok=True)
    agent.write_text("---\nname: local-probe\ndescription: Check local listing\n---\nRead only.\n")
    assert invoke("agent", "list").splitlines() == ["local-probe"]
    assert json.loads(invoke("plugin", "list")) == []

    plugin = home / "plugin"
    plugin.mkdir()
    invalid = json.loads(invoke("plugin", "validate", plugin, expected=1))
    assert any(item["severity"] == "error" for item in invalid["findings"])
    (plugin / "plugin.json").write_text(json.dumps(dict(name="probe", version="0.1.0", description="Local probe")))
    valid = json.loads(invoke("plugin", "validate", plugin, "--strict"))
    assert valid["name"] == "probe" and valid["manifest"] == "plugin.json"
    assert Path(valid["dir"]).resolve() == plugin
    assert not any(item["severity"] == "error" for item in valid["findings"])
    assert json.loads(invoke("plugin", "list")) == []
