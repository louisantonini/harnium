"""Read-only remote-control status CLI command leaves no filesystem residue."""
MEMBERS = ["session.remote-control.status"]

import tempfile
from pathlib import Path
from filesystem_fixture import reader

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    project = root / "project"
    project.mkdir()
    invoke = reader("antigravity", root, project)
    invoke("cli", "remote-control", "status")
