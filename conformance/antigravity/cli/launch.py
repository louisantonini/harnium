"""Installed AGY handoff checks under an empty home, without account access."""

MEMBERS = ['capabilities', 'instance.terminal.list', 'launch.acp', 'launch.interactive']

import json
import os
from pathlib import Path
import pty
import select
import signal
import subprocess
import sys
import tempfile
import time
import threading

binary = Path(sys.argv[1]).resolve()
cli = [binary, "antigravity", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]
with tempfile.TemporaryDirectory() as home:
    env = dict(PATH=os.environ["PATH"], HOME=home, XDG_CONFIG_HOME=home, XDG_CACHE_HOME=home,
               BROWSER="/usr/bin/false", TERM="xterm-256color")
    def invoke(*args):
        return subprocess.run([*cli, *args], env=env, cwd=home, capture_output=True, timeout=15)

    caps = json.loads(invoke("capabilities").stdout)["result"]
    assert caps["version_match"] and caps["installed_version"] == "1.5.31"
    assert set(caps["counts"]) == {"commands", "implemented"}
    assert caps["counts"]["commands"] == len(caps["commands"])
    assert caps["counts"]["implemented"] == len(caps["reference"])
    assert all(entry["implemented"] is True for entry in caps["reference"].values())
    assert caps["commands"]["acp session list"] == "acp.session.list"
    assert caps["commands"]["cli acp"] == "launch.acp"
    assert caps["commands"]["cli launch"] == "launch.interactive"
    assert caps["commands"]["process instance list"] == "instance.terminal.list"
    assert invoke("launch", "--resume", "a").returncode
    assert invoke("session", "list", "--project", home).returncode
    assert invoke("instance", "list", "--project", home).returncode
    assert invoke("cli", "launch", "--resume", "a", "--", "--conversation=b").returncode
    assert invoke("acp", "session", "list", "--project", home + "/absent").returncode
    request = dict(jsonrpc="2.0", id=1, method="initialize",
                   params=dict(protocolVersion=1, clientCapabilities={}))
    def terminals(path):
        result = invoke("process", "instance", "list", "--project", path)
        assert result.returncode == 0, result.stderr
        return json.loads(result.stdout)["result"]["instances"]

    assert not terminals(home)
    with subprocess.Popen([*cli, "cli", "acp"], env=env, cwd=home, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE, start_new_session=True) as proc:
        try:
            proc.stdin.write((json.dumps(request) + "\n").encode())
            proc.stdin.flush()
            assert select.select([proc.stdout], [], [], 10)[0]
            response = json.loads(proc.stdout.readline())
            assert response["id"] == 1
            assert response["result"]["agentInfo"]["version"] == "1.5.31"
            assert terminals(home) == [dict(pid=proc.pid, project=str(Path(home).resolve()), terminal=None, attachable=False)]
        finally:
            proc.kill()
    master, slave = pty.openpty()
    proc = subprocess.Popen([*cli, "cli", "launch"], env=env, cwd=home, stdin=slave, stdout=slave,
                            stderr=slave, start_new_session=True)
    os.close(slave)
    try:
        deadline = time.monotonic() + 10
        output = b""
        while time.monotonic() < deadline and proc.poll() is None:
            if select.select([master], [], [], 0.1)[0]:
                output += os.read(master, 8192)
                if b"antigravity" in output.lower():
                    break
        assert proc.poll() is None and b"antigravity" in output.lower(), "expected Antigravity TUI"
        def drain():
            try:
                while os.read(master, 8192):
                    pass
            except OSError:
                pass
        reader = threading.Thread(target=drain, daemon=True)
        reader.start()
        rows = terminals(home)
        assert len(rows) == 1 and rows[0]["pid"] == proc.pid and not rows[0]["attachable"], rows
        assert rows[0]["project"] == str(Path(home).resolve())
        child = Path(home) / "nested"
        child.mkdir()
        assert not terminals(child)
    finally:
        if proc.poll() is None:
            os.killpg(proc.pid, signal.SIGKILL)
        os.close(master)
        proc.wait(timeout=5)
    assert not terminals(home)
    fake = Path(home) / "agy"
    fake.write_text("#!/bin/sh\necho 0.0.0\n")
    fake.chmod(0o700)
    env["PATH"] = home
    incompatible = json.loads(invoke("capabilities").stdout)["result"]
    assert not incompatible["version_match"] and incompatible["counts"] == caps["counts"]
    assert incompatible["reference"]["capabilities"]["available"] is True
    for member in ("instance.terminal.list", "launch.acp", "launch.interactive"):
        assert incompatible["reference"][member]["available"] is False
    assert invoke("acp", "session", "list", "--project", home).returncode
print("AGY isolated PTY, ACP handoff, discovery and version guards passed.")
