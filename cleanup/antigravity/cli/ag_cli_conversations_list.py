"""Read-only conversations list CLI command leaves no filesystem residue."""
MEMBERS = ["session.conversations.list"]

import tempfile
from pathlib import Path
from filesystem_fixture import reader

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    project = root / "project"
    project.mkdir()
    invoke = reader("antigravity", root, project)
    invoke("cli", "conversations", "list")
