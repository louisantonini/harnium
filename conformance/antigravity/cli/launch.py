"""Installed AGY handoff checks under an empty home, without account access."""

MEMBERS = ['launch.acp', 'launch.interactive', 'session.remote-control.status']

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from handoff import acp, terminal

REVISION = os.environ["HARNCTL_TARGET_REVISION"]

binary = Path(sys.argv[1]).resolve()
cli = [binary, "antigravity", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]
with tempfile.TemporaryDirectory() as home:
    env = dict(PATH=os.environ["PATH"], HOME=home, XDG_CONFIG_HOME=home, XDG_CACHE_HOME=home,
               BROWSER="/usr/bin/false", TERM="xterm-256color")
    def invoke(*args):
        return subprocess.run([*cli, *args], env=env, cwd=home, capture_output=True, timeout=15)

    caps = json.loads(invoke("bindings").stdout)["result"]
    assert caps["version_match"] and caps["installed_version"] == REVISION
    assert set(caps["counts"]) == {"commands", "implemented"}
    assert caps["counts"]["commands"] == len(caps["commands"])
    assert caps["counts"]["implemented"] == sum(map(len, caps["interfaces"].values()))
    assert all(entry["implemented"] is True for entry in (v for entries in caps["interfaces"].values() for v in entries.values()))
    assert caps["commands"]["acp session list"] == "acp.session.list"
    assert caps["commands"]["cli acp"] == "launch.acp"
    assert caps["commands"]["cli launch"] == "launch.interactive"
    assert caps["commands"]["process instance list"] == "instance.terminal.list"
    assert caps["interfaces"]["cli"]["session.remote-control.session"]["available"] is None
    status = invoke("cli", "remote-control", "status")
    assert status.returncode == 0, status.stderr
    observed = json.loads(status.stdout)["result"]
    native = subprocess.run(["agy", "remote-control", "status"], cwd=home, env=env, stdin=subprocess.DEVNULL,
                            capture_output=True, check=True, timeout=15, text=True)
    assert observed["output"] == native.stdout
    assert f"Daemon status: {observed['daemon_status']}" in native.stdout.splitlines()
    assert invoke("launch", "--resume", "a").returncode
    assert invoke("session", "list", "--project", home).returncode
    assert invoke("instance", "list", "--project", home).returncode
    assert invoke("cli", "launch", "--resume", "a", "--", "--conversation=b").returncode
    assert invoke("acp", "session", "list", "--project", home + "/absent").returncode
    with acp(cli, env, home) as proc:
        assert proc.poll() is None
    with terminal(cli, env, home) as proc:
        assert proc.poll() is None
    fake = Path(home) / "agy"
    fake.write_text("#!/bin/sh\necho 0.0.0\n")
    fake.chmod(0o700)
    env["PATH"] = home
    incompatible = json.loads(invoke("bindings").stdout)["result"]
    assert not incompatible["version_match"] and incompatible["counts"] == caps["counts"]
    assert incompatible["interfaces"]["adapter"]["bindings"]["available"] is True
    for member in ("instance.terminal.list", "launch.acp", "launch.interactive"):
        assert incompatible["interfaces"]["process" if member == "instance.terminal.list" else "cli"][member]["available"] is False
    assert invoke("acp", "session", "list", "--project", home).returncode
print("AGY isolated PTY, ACP handoff, discovery and version guards passed.")
