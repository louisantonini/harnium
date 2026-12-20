"""Check disposable ACP child and workspace lifetime for available commands."""
MEMBERS = ["acp.session.available-commands"]

import json
import os
from pathlib import Path
import secrets
import select
import signal
import subprocess
import sys
import tempfile
import time

from context_fixture import child, wait_for_exit
from filesystem_fixture import snapshot


def init_dummy_auth(env, home):
    with subprocess.Popen(
        ["agy", "acp", "--disable-telemetry"],
        cwd=home, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL, bufsize=0,
    ) as proc:
        try:
            for req_id, method, params in (
                (1, "initialize", {"protocolVersion": 1, "clientCapabilities": {}}),
                (2, "authenticate", {"methodId": "gemini-api-key"}),
            ):
                proc.stdin.write((json.dumps({"jsonrpc": "2.0", "id": req_id, "method": method, "params": params}) + "\n").encode())
                deadline = time.monotonic() + 15
                while time.monotonic() < deadline:
                    if select.select([proc.stdout], [], [], max(0.05, deadline - time.monotonic()))[0]:
                        line = proc.stdout.readline().decode()
                        if line and json.loads(line).get("id") == req_id:
                            break
                else:
                    raise TimeoutError(f"agy acp {method} timed out")
        finally:
            if proc.stdin:
                proc.stdin.close()
            if proc.poll() is None:
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)


cli = [Path(sys.argv[1]).resolve(), "antigravity", f"--trace={Path(sys.argv[2]).resolve()}"]
skill_name = f"probe-skill-{secrets.token_hex(4)}"
with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    home, tmp, project = root / "home", root / "tmp", root / "project"
    for d in (home, tmp, project):
        d.mkdir()
    skill_dir = project / ".agents" / "skills" / skill_name
    skill_dir.mkdir(parents=True)
    (skill_dir / "SKILL.md").write_text(f"---\nname: {skill_name}\ndescription: Scope check.\n---\nNo actions.\n")
    env = dict(
        PATH=os.environ["PATH"], HOME=str(home), XDG_CONFIG_HOME=str(home), XDG_CACHE_HOME=str(home),
        TMPDIR=str(tmp), BROWSER="/usr/bin/false", GEMINI_API_KEY="dummy-test-key",
        HTTP_PROXY="http://127.0.0.1:1", HTTPS_PROXY="http://127.0.0.1:1",
        ALL_PROXY="http://127.0.0.1:1", NO_PROXY="127.0.0.1,localhost",
    )
    init_dummy_auth(env, home)
    before = snapshot(project)
    for sig in (signal.SIGTERM, signal.SIGKILL, None):
        pid = None
        with subprocess.Popen([*cli, "acp", "session", "commands", "--project", project], env=env, cwd=root,
                              stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
            try:
                pid = child(proc, " acp")
                if sig:
                    proc.send_signal(sig)
                out, err = proc.communicate(timeout=40)
                assert proc.returncode == (-sig if sig else 0), err
                if not sig:
                    result = json.loads(out)["result"]
                    assert result["session_id"] and result["project"] == str(project), result
                    assert any(c.get("name") == skill_name for c in result["commands"]), result
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)
        if pid is not None:
            wait_for_exit(pid)
        assert not list(tmp.glob("harnctl-*"))
        assert snapshot(project) == before
