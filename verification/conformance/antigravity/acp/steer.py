"""Require indirect evidence of delivery from the second in-flight prompt."""
MEMBERS = ["turn.steer"]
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
    project = Path(work).resolve()
    marker = secrets.token_hex(8)
    raw = subprocess.check_output(
        [*cli, "acp", "turn", "steer", "--project", project, "--model", "gemini-4-hydrogen", "--effort", "low",
         "--text", "List thirty kinds of trees. No tools.",
         "--steer", f"Stop listing. Reply only with {marker}. No tools."],
        cwd=project, env=dict(os.environ, BROWSER="/usr/bin/false"), timeout=90)
    result = json.loads(raw)["result"]
    assert result["session_id"] and result["stop_reason"] == result["steer_stop_reason"] == "end_turn"
    assert marker not in result["pre_steer_text"]
    assert marker in result["post_steer_text"], "no marker after steering"
    assert result["post_steer_text"] == result["concurrent_text"] + result["post_initial_reply_text"]
    assert result["text"] == result["pre_steer_text"] + result["post_steer_text"]
