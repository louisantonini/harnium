"""Probe resource delivery and recall after resume without an earlier assistant echo."""
MEMBERS = ["acp.turn.prompt.embedded-context", "acp.session.resume"]
REQUIRES = ["account"]

import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile

cli = [Path(sys.argv[1]).resolve(), "antigravity", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]
with tempfile.TemporaryDirectory() as work:
    project = Path(work).resolve()

    def turn(text, *args):
        res = subprocess.run(
            [*cli, "acp", "turn", "start", "--project", project, "--model", "gemini-4-hydrogen",
             "--effort", "low", "--text", text + " Do not use any tools.", *args],
            capture_output=True, text=True, timeout=60, cwd=project,
            env=dict(os.environ, BROWSER="/usr/bin/false"), check=True,
        )
        result = json.loads(res.stdout)["result"]
        assert result["stop_reason"] == "end_turn", result
        return result

    label, secret = secrets.token_hex(6), secrets.token_hex(8)
    first = turn("Return only the public label in the embedded resource. Never echo the other value in this reply.",
                 "--context", (project / "codes.txt").as_uri(), f"Public label: {label}. Recall value: {secret}.")
    assert label in first["text"] and secret not in first["text"], first
    prompt = "What was the recall value from the embedded resource on our first turn? Return only that value or NONE if unavailable."
    resumed = turn(prompt, "--session", first["session_id"])
    assert resumed["session_id"] == first["session_id"] and secret in resumed["text"], resumed
    sibling = turn(prompt)
    assert sibling["session_id"] != first["session_id"] and secret not in sibling["text"], sibling
