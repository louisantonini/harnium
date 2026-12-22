"""Inspect a disposable fixture, including empty directories and replaced files."""
import json
import os
from pathlib import Path
import subprocess
import sys


def snapshot(root):
    def entry(path):
        stat = path.lstat()
        data = os.readlink(path) if path.is_symlink() else path.read_bytes() if path.is_file() else None
        return stat.st_ino, stat.st_mode, stat.st_mtime_ns, data
    return {path.relative_to(root): entry(path) for path in root.rglob("*")}


def reader(harness, root, project):
    cli = [Path(sys.argv[1]).resolve(), harness, f"--trace={Path(sys.argv[2]).resolve()}"]
    env = dict(PATH=os.environ["PATH"], HOME=str(root), XDG_CONFIG_HOME=str(root), XDG_CACHE_HOME=str(root),
               CLAUDE_CONFIG_DIR=str(root / ".claude"), CODEX_HOME=str(root / ".codex"), TMPDIR=str(root))
    before = snapshot(root)

    def invoke(*args, fail=False):
        result = subprocess.run([*cli, *args], env=env, cwd=project, stdin=subprocess.DEVNULL,
                                capture_output=True, timeout=10)
        assert snapshot(root) == before, f"fixture modified by {args}"
        if fail:
            assert result.returncode > 0 and not result.stdout, result
        else:
            assert result.returncode == 0, result.stderr
            return json.loads(result.stdout)["result"]

    return invoke
