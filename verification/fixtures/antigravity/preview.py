"""Seed one conversation in an isolated AGY profile with a loopback responder."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
from verification.fixtures.antigravity.loopback_fixture import HoldableGeminiServer, isolated_env, init_dummy_auth

def check(interface):
    with tempfile.TemporaryDirectory() as work, HoldableGeminiServer("local-answer") as server:
        root = Path(work).resolve()
        home, project = root / "home", root / "project"
        home.mkdir()
        project.mkdir()
        env = isolated_env(home, root, base_url=server.url)
        init_dummy_auth(env)
        def run(*args):
            cmd = [Path(sys.argv[1]).resolve(), "antigravity", f"--trace={Path(sys.argv[2]).resolve()}", *args]
            return json.loads(subprocess.check_output(cmd, env=env, cwd=project, timeout=35, stdin=subprocess.DEVNULL))["result"]

        sid = run("acp", "turn", "start", "--project", project, "--text", "local-question")["session_id"]
        if interface == "acp":
            for scope in (["--all-projects"], ["--project", project]):
                row, = run("acp", "session", "index", *scope)["rows"]
                assert row["id"] == sid and row["path"] == str(project), row
        else:
            result = run("conversation", "session", "text", "--project", project, "--session", sid, "--limit", "1024")
            assert result["messages"] == [{"user": True, "text": "<USER_REQUEST>\nlocal-question\n</USER_REQUEST>"}, {"user": False, "text": "local-answer"}], result
