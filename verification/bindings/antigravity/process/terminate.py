"""Verify the exact terminal, presence owner and expected response step."""
MEMBERS = ["instance.terminate"]
REQUIRES = ["account"]

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from verification.fixtures.exit_fixture import check_exit

cli = [Path(sys.argv[1]).resolve(), "antigravity", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]
with tempfile.TemporaryDirectory() as work:
    project = Path(work).resolve()
    env = dict(os.environ, TERM="xterm-256color", BROWSER="/usr/bin/false")
    brain = Path.home() / ".gemini/antigravity-cli/brain"

    def call(*args):
        return json.loads(subprocess.check_output([*cli, *args], env=env, cwd=project, timeout=50))["result"]

    model = ["--model", "gemini-4-hydrogen", "--effort", "low"]
    sid = call("acp", "turn", "start", "--project", project, *model, "--text", "Reply only ok. No tools.")["session_id"]

    def identify(pid):
        for row in call("process", "instance", "list", "--project", project)["instances"]:
            if row["pid"] == pid and row["conversation_ids"] == [sid]:
                step, = call("conversation", "activity", "--brain", brain, "--session", sid, "--limit", "1")["steps"]
                return ["--terminal", row["terminal"], "--brain", brain, "--expect-step", str(step["step"])]

    settings = json.dumps({"trustedWorkspaces": [str(project)]})
    check_exit(cli, project, env, sid, identify, [*model, "--", "--settings=" + settings])
    assert call("acp", "session", "load", "--project", project, "--session", sid)["chunks"]
