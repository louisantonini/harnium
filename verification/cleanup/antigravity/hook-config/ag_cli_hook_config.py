"""hook-config create writes only <project>/.agents/hooks.json, preserves existing state, and rejects bad inputs cleanly."""
MEMBERS = [
    "hooks.PostInvocation",
    "hooks.PostToolUse",
    "hooks.PreInvocation",
    "hooks.PreToolUse",
    "hooks.SessionStart",
    "hooks.Stop",
    "hooks.register.config",
]

import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile

from verification.fixtures.filesystem_fixture import snapshot

cli = [Path(sys.argv[1]).resolve(), "antigravity", f"--trace={Path(sys.argv[2]).resolve()}"]
with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    home = root / "home"
    tmp_dir = root / "tmp"
    project = root / "project"
    preexisting = root / "preexisting"
    sibling = root / "sibling"
    for d in (home, tmp_dir, project, preexisting, sibling):
        d.mkdir()

    # Pre-seed user config, project skill/notes, preexisting hooks.json, and sibling files to verify preservation.
    user_hooks = home / ".gemini" / "config" / "hooks.json"
    user_hooks.parent.mkdir(parents=True)
    user_hooks.write_text('{"user":{"Stop":[{"type":"command","command":"/usr/bin/true"}]}}\n')

    proj_skill = project / ".agents" / "skills" / "keep" / "SKILL.md"
    proj_skill.parent.mkdir(parents=True)
    proj_skill.write_text("---\nname: keep\ndescription: Preserve.\n---\n")
    (project / "notes.txt").write_text("keep-project\n")
    (sibling / "notes.txt").write_text("keep-sibling\n")

    existing_hooks = preexisting / ".agents" / "hooks.json"
    existing_hooks.parent.mkdir(parents=True)
    existing_hooks.write_text('{"existing":{"PreInvocation":[{"type":"command","command":"/usr/bin/true"}]}}\n')

    nonexec = root / "nonexec.sh"
    nonexec.write_text("#!/bin/sh\nexit 0\n")
    nonexec.chmod(0o600)

    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        XDG_CONFIG_HOME=str(home),
        XDG_CACHE_HOME=str(home),
        TMPDIR=str(tmp_dir),
    )
    before = snapshot(root)

    # Rejected calls must fail cleanly without modifying any file or leaving temp files.
    for bad_args in (
        ["hook-config", "create", "--project", str(project)],
        ["hook-config", "create", "--project", str(project), "--stop", str(nonexec)],
        ["hook-config", "create", "--project", str(project), "--stop", str(sibling)],
        ["hook-config", "create", "--project", str(project), "--stop", "/usr/bin/true", "--matcher", "read_file"],
        ["hook-config", "create", "--project", str(project), "--pre-tool-use", "/usr/bin/true", "--matcher", "   "],
    ):
        bad = subprocess.run([*cli, *bad_args], env=env, cwd=project, stdin=subprocess.DEVNULL,
                             capture_output=True, timeout=10)
        assert bad.returncode != 0 and not bad.stdout, (bad_args, bad)
        assert snapshot(root) == before, f"rejected call modified fixture: {bad_args}"

    # Preexisting .agents/hooks.json must fail without overwriting or leaving temp residue.
    bad_existing = subprocess.run(
        [*cli, "hook-config", "create", "--project", str(preexisting), "--stop", "/usr/bin/true"],
        env=env, cwd=project, stdin=subprocess.DEVNULL, capture_output=True, timeout=10,
    )
    assert bad_existing.returncode != 0 and not bad_existing.stdout, bad_existing
    after_existing = snapshot(root)
    assert set(after_existing) == set(before), f"unexpected entries: {set(after_existing) ^ set(before)}"
    assert {k for k in before if before[k] != after_existing[k]} <= {Path("preexisting/.agents")}
    before = after_existing

    args = [
        *cli, "hook-config", "create", "--project", str(project),
        "--matcher", "read_file",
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
    payload = json.loads(res.stdout)["result"]

    hooks_file = project / ".agents" / "hooks.json"
    assert hooks_file.is_file(), "hooks.json not created"
    assert Path(payload["path"]) == hooks_file
    assert stat.S_IMODE(hooks_file.stat().st_mode) == 0o600
    parsed = json.loads(hooks_file.read_text())
    assert set(parsed["harnctl"]) == {
        "SessionStart", "PreToolUse", "PostToolUse", "PreInvocation", "PostInvocation", "Stop"
    }
    assert parsed["harnctl"]["PreToolUse"][0]["matcher"] == "read_file"
    assert parsed["harnctl"]["PostToolUse"][0]["matcher"] == "read_file"

    after = snapshot(root)
    extra = {k for k in after if k not in before} - {Path("project/.agents/hooks.json")}
    assert not extra, f"unexpected residue: {extra}"
    changed = {k for k in before if before[k] != after.get(k) and k != Path("project/.agents")}
    assert not changed, f"unexpected modifications: {changed}"

    # Re-running against an already-configured project must fail and preserve hooks.json byte-for-byte.
    again = subprocess.run(args, env=env, cwd=project, stdin=subprocess.DEVNULL,
                           capture_output=True, timeout=10)
    assert again.returncode != 0 and not again.stdout, again
    after_again = snapshot(root)
    assert set(after_again) == set(after), f"unexpected entries: {set(after_again) ^ set(after)}"
    assert {k for k in after if after[k] != after_again[k]} <= {Path("project/.agents")}
