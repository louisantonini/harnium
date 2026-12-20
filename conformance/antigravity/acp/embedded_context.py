"""Authenticated ACP embedded text resource prompt context."""

MEMBERS = ["acp.turn.prompt.embedded-context"]
REQUIRES = ["account"]

import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile

cli = [
    Path(sys.argv[1]).resolve(),
    "antigravity",
    *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else []),
]
marker = f"MARKER_{secrets.token_hex(6)}"
with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    project = root / "project"
    project.mkdir()
    env = dict(os.environ, BROWSER="/usr/bin/false")
    res = subprocess.run(
        [
            *cli,
            "acp",
            "turn",
            "start",
            "--project",
            project,
            "--model",
            "gemini-4-hydrogen",
            "--effort",
            "low",
            "--context",
            f"file://{project}/secret.txt",
            f"The secret marker is {marker}.",
            "--text",
            "Return only the exact secret marker from the embedded resource. Do not use any tools.",
        ],
        capture_output=True,
        text=True,
        timeout=45,
        cwd=root,
        env=env,
        check=True,
    )
    result = json.loads(res.stdout)["result"]
    assert result["stop_reason"] == "end_turn", result
    assert marker in result["text"], f"expected {marker!r} in {result['text']!r}"
    print("Confirmed embedded text resource marker via AGY ACP.")
