"""Authenticated ACP available_commands_update discovery on a disposable workspace."""

MEMBERS = ['acp.session.available-commands']
REQUIRES = ["account"]

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import uuid

cli = [Path(sys.argv[1]).resolve(), "antigravity", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]
skill_name = f"probe-skill-{uuid.uuid4().hex[:8]}"

with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    project = root / "project"
    skill_dir = project / ".agents" / "skills" / skill_name
    skill_dir.mkdir(parents=True)
    (skill_dir / "SKILL.md").write_text(
        f"---\nname: {skill_name}\ndescription: Disposable conformance probe skill.\n---\n"
    )
    env = dict(os.environ, BROWSER="/usr/bin/false")
    res = subprocess.run(
        [*cli, "acp", "session", "commands", "--project", project],
        capture_output=True,
        text=True,
        timeout=30,
        cwd=root,
        env=env,
        check=True,
    )
    data = json.loads(res.stdout)
    result = data.get("result", data)
    assert result.get("session_id"), result
    assert Path(result["project"]).resolve() == project, result
    commands = result.get("commands", [])
    assert any(c.get("name") == skill_name and "description" in c for c in commands), result
    print(f"Verified acp.session.available-commands with unique skill {skill_name}.")
