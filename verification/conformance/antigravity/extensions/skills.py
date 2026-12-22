"""Confirm AGY's native discovery result, including project isolation."""
MEMBERS = ["skill.discover"]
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

    def discover(cwd):
        raw = subprocess.check_output([*cli, "extensions", "skill", "discover", "--project", cwd],
                                      cwd=root, env=dict(os.environ, BROWSER="/usr/bin/false"), timeout=35)
        result = json.loads(raw)["result"]
        assert result["project"] == str(cwd)
        return [s for s in result["skills"] if s["name"] == name]

    def expect(description):
        entry, = discover(project)
        assert Path(entry["path"]).resolve() == skill and entry["description"] == description

    expect("Probe skill.")
    assert not discover(other)
    skill.write_text(skill.read_text().replace("Probe skill.", "Revised skill."))
    expect("Revised skill.")
    skill.unlink()
    assert not discover(project)
