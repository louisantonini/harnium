"""Verify Query.supportedCommands returns project skills and updates after reload."""
MEMBERS = ["session.query", "skills.list"]
REQUIRES = ["sdk"]

import os
from pathlib import Path
import subprocess
import sys
import tempfile

from verification.fixtures.claude.fixture import harnctl
from verification.fixtures.claude.query_fixture import Client


def check_commands(commands):
    assert isinstance(commands, list), commands
    for cmd in commands:
        assert isinstance(cmd, dict), cmd
        assert isinstance(cmd.get("name"), str), cmd
        assert isinstance(cmd.get("description"), str), cmd
        assert isinstance(cmd.get("argumentHint"), str), cmd
        if "aliases" in cmd:
            assert isinstance(cmd["aliases"], list) and all(isinstance(a, str) for a in cmd["aliases"]), cmd
        if "builtin" in cmd:
            assert isinstance(cmd["builtin"], bool), cmd
    return {cmd["name"]: cmd for cmd in commands}


def write_skill(project, name, description):
    skill_dir = project / ".claude" / "skills" / name
    skill_dir.mkdir(parents=True, exist_ok=True)
    (skill_dir / "SKILL.md").write_text(f"---\nname: {name}\ndescription: {description}\n---\n")


with tempfile.TemporaryDirectory() as tmp:
    home = Path(tmp).resolve()
    project = home / "project"
    project.mkdir()
    write_skill(project, "alpha", "Alpha skill")
    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        TMPDIR=str(home),
        CLAUDE_CONFIG_DIR=str(home / ".claude"),
        ANTHROPIC_AUTH_TOKEN="local-test", ANTHROPIC_BASE_URL="http://127.0.0.1:1",
        DISABLE_AUTOUPDATER="1",
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
    )
    proc = subprocess.Popen(
        [*harnctl, "sdk", "query", "--sdk", sys.argv[3], "--project", project, "--project-settings", "--list-skills"],
        cwd=project,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    )
    try:
        client = Client(proc)
        initial = check_commands(client.wait("control_response", "initial-commands"))
        assert "alpha" in initial and "beta" not in initial, initial

        write_skill(project, "beta", "Beta skill")
        client.send({"type": "control_request", "request_id": "r1", "request": {"subtype": "reload_skills"}})
        client.wait("control_response", "r1")

        client.send({"type": "control_request", "request_id": "c1", "request": {"subtype": "supported_commands"}})
        updated = check_commands(client.wait("control_response", "c1"))
        assert "alpha" in updated and "beta" in updated, updated

        proc.stdin.close()
        assert proc.wait(timeout=12) == 0
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()
        proc.stdin.close()
        proc.stdout.close()
