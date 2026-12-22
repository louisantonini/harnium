"""Confirm AGY's native discovery result, including project isolation."""
MEMBERS = ["extensions.skill.discover"]
REQUIRES = ["account"]

import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile

cli = [Path(sys.argv[1]).resolve(), "antigravity", f"--trace={Path(sys.argv[2]).resolve()}"]
with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    project, other = root / "project", root / "other"
    other.mkdir()
    name = "probe-" + secrets.token_hex(6)
    skill = project / ".agents" / "skills" / name / "SKILL.md"
    skill.parent.mkdir(parents=True)
    skill.write_text(f"---\nname: {name}\ndescription: Probe skill.\n---\nNo actions.\n")
    for cwd in (project, other):
        raw = subprocess.check_output([*cli, "extensions", "skill", "discover", "--project", cwd],
                                      cwd=root, env=dict(os.environ, BROWSER="/usr/bin/false"), timeout=35)
        result = json.loads(raw)["result"]
        assert result["project"] == str(cwd)
        found = [s for s in result["skills"] if s["name"] == name]
        if cwd == project:
            entry, = found
            assert Path(entry["path"]).resolve() == skill and entry["description"] == "Probe skill."
        else:
            assert not found
