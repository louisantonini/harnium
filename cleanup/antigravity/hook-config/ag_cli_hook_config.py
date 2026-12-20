"""hook-config create writes only <project>/.agents/hooks.json and leaves no other residue."""
MEMBERS = [
    "hooks.PostInvocation",
    "hooks.PostToolUse",
    "hooks.PreInvocation",
    "hooks.PreToolUse",
    "hooks.SessionStart",
    "hooks.Stop",
    "hooks.register.config",
]

import os
import subprocess
import sys
import tempfile
from pathlib import Path
from filesystem_fixture import snapshot

cli = [Path(sys.argv[1]).resolve(), "antigravity", f"--trace={Path(sys.argv[2]).resolve()}"]
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    project = root / "project"
    sibling = root / "sibling"
    project.mkdir()
    sibling.mkdir()
    env = dict(PATH=os.environ["PATH"], HOME=str(root), XDG_CONFIG_HOME=str(root),
               XDG_CACHE_HOME=str(root), TMPDIR=str(root))
    before = snapshot(root)

    args = [
        *cli, "hook-config", "create", "--project", str(project),
        "--session-start", "/usr/bin/true",
        "--pre-tool-use", "/usr/bin/true",
        "--post-tool-use", "/usr/bin/true",
        "--pre-invocation", "/usr/bin/true",
        "--post-invocation", "/usr/bin/true",
        "--stop", "/usr/bin/true",
    ]
    res = subprocess.run(args, env=env, cwd=project, stdin=subprocess.DEVNULL,
                         capture_output=True, timeout=10)
    assert res.returncode == 0, res.stderr

    hooks_file = project / ".agents" / "hooks.json"
    assert hooks_file.is_file(), "hooks.json not created"
    after = snapshot(root)
    extra = {k for k in after if k not in before} - {
        Path("project/.agents"),
        Path("project/.agents/hooks.json"),
    }
    assert not extra, f"unexpected residue: {extra}"
    changed = {k for k in before if before[k] != after.get(k) and k != Path("project")}
    assert not changed, f"unexpected modifications: {changed}"
