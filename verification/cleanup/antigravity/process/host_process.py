"""Read-only antigravity process instance list leaves no residue."""

MEMBERS = [
    "instance.terminal.list",
]

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

cli = [
    str(Path(sys.argv[1]).resolve()),
    "antigravity",
    *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else []),
]

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp).resolve()
    project = root / "project"
    project.mkdir()
    (project / "marker.txt").write_text("keep-unchanged\n")
    home = root / "home"
    home.mkdir()
    env = dict(os.environ, HOME=str(home), XDG_CONFIG_HOME=str(home), XDG_CACHE_HOME=str(home))

    res = subprocess.run(
        [*cli, "process", "instance", "list", "--project", str(project)],
        cwd=project,
        env=env,
        capture_output=True,
        text=True,
        check=True,
    )
    data = json.loads(res.stdout)
    assert isinstance(data["result"], dict)

    assert sorted(p.name for p in home.iterdir()) == []
    assert sorted(p.name for p in project.iterdir()) == ["marker.txt"]
    assert (project / "marker.txt").read_text() == "keep-unchanged\n"
