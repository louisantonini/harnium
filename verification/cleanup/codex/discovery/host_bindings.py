"""Read-only discovery bindings inspection leaves no residue."""

MEMBERS = ["bindings"]

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from verification.fixtures.filesystem_fixture import snapshot

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None
cli = [str(binary), "codex", *([f"--trace={trace_arg}"] if trace_arg is not None else [])]

def norm_snapshot(watch_root: Path, tmpdir: Path) -> dict:
    """Keep all contents, inodes, and modes strict; allow only TMPDIR's own directory mtime."""
    rel_tmp = tmpdir.relative_to(watch_root)
    return {
        path: (entry[0], entry[1], None, entry[3]) if path == rel_tmp else entry
        for path, entry in snapshot(watch_root).items()
    }


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp).resolve()
    project = root / "project"
    home = root / "home"
    codex_home = root / "codex_home"
    tmpdir = root / "tmp"
    xdg = root / "xdg"
    for directory in (project, home, codex_home, tmpdir, xdg):
        directory.mkdir(parents=True)
    (project / "marker.txt").write_text("keep-unchanged\n", encoding="utf-8")

    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        CODEX_HOME=str(codex_home),
        TMPDIR=str(tmpdir),
        XDG_CONFIG_HOME=str(xdg),
        XDG_CACHE_HOME=str(xdg),
        NO_COLOR="1",
    )
    before = norm_snapshot(root, tmpdir)

    res = subprocess.run(
        [*cli, "bindings"],
        cwd=project,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=15,
        check=True,
    )
    data = json.loads(res.stdout)
    assert data["meta"]["binding"] == "bindings"
    assert data["meta"]["outcome"] == "observed"
    interfaces = data["result"]["interfaces"]
    assert "discovery" in interfaces and "app-server" in interfaces
    assert interfaces["discovery"]["bindings"]["implemented"] is True
    assert norm_snapshot(root, tmpdir) == before

    fail = subprocess.run(
        [*cli, "bindings", "--no-such-flag"],
        cwd=project,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=15,
    )
    assert fail.returncode != 0 and not fail.stdout
    assert norm_snapshot(root, tmpdir) == before

    res2 = subprocess.run(
        [*cli, "bindings"],
        cwd=project,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=15,
        check=True,
    )
    assert json.loads(res2.stdout)["result"]["interfaces"].keys() == interfaces.keys()
    assert norm_snapshot(root, tmpdir) == before
