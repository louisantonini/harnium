"""harnctl failure semantics with a controlled native executable. No harness evidence."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

binary = Path(sys.argv[1]).resolve(strict=True)
with tempfile.TemporaryDirectory() as work:
    home = Path(work)
    fake = home / "claude"
    def write_fake(version_line):
        fake.write_text(f"""#!/bin/sh
case "$1" in
--version) echo '{version_line}' ;;
agents) echo '[{{"kind":"background","id":"abc","state":"running","pid":77}}]' ;;
stop) echo attempted >> calls; exit 42 ;;
*) exit 99 ;;
esac
""")
        fake.chmod(0o700)

    write_fake("other (Claude Code)")

    def invoke(*args):
        return subprocess.run([binary, "claude", "--trace", *args], cwd=work, timeout=5,
                              env=dict(PATH=work, HOME=work), capture_output=True, text=True)

    assert invoke("runtime", "inspect", "draft", "--socket", str(home / "test")).returncode != 0
    assert invoke("cli", "launch", "--inspect-socket", str(home / "test")).returncode != 0
    assert invoke("launch").returncode != 0
    assert invoke("inspect", "draft", "--socket", str(home / "test")).returncode != 0
    assert invoke("stop", "abc").returncode != 0
    write_fake("2.1.332 (Claude Code)")
    for extra in ("--fork-session=true", "-cp", "--from-pr=123", "-rfoo"):
        invalid = invoke("cli", "launch", "--resume", "11111111-2222-4333-8444-555555555555", "--", extra)
        assert invalid.returncode == 1 and "conflicting session" in invalid.stderr
    # After exec harnctl cannot infer whether a failed command already changed state.
    # Create .claude/sessions so the empty-store optimization does not short-circuit stop.
    sessions_dir = home / ".claude" / "sessions"
    sessions_dir.mkdir(parents=True)
    failed = invoke("cli", "stop", "abc")
    assert failed.returncode == 42 and not failed.stdout
    assert json.loads(failed.stderr) == dict(harness="claude", namespace="cli", binding="stop", outcome="handoff_requested")
    assert (home / "calls").read_text().splitlines() == ["attempted"]
    assert list(sessions_dir.iterdir()) == []
    print("Unsupported revision, conflicting controls and uncertain handoff passed.")
