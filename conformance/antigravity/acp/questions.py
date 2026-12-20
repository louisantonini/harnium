"""Authenticated ACP form interaction with a disposable project."""

MEMBERS = ['acp.elicitation.question']
REQUIRES = ["account"]

import json
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile

cli = [Path(sys.argv[1]).resolve(), "antigravity", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else []), "acp", "question", "prompt"]
with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    project = root / "project"
    project.mkdir()
    text = ("Use the ask_question tool exactly once to ask me to choose a folder color from Blue or Yellow. "
            "Use a single-select question. After I answer, reply only the chosen color. No other tools.")
    with subprocess.Popen([*cli, "--project", project, "--timeout-ms", "12000", "--text", text], cwd=root,
                          env=dict(os.environ, BROWSER="/usr/bin/false"), stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE) as proc:
        try:
            assert select.select([proc.stdout], [], [], 45)[0]
            line = proc.stdout.readline()
            assert line, proc.stderr.read()
            event = json.loads(line)
            assert event["event"] == "question", event
            fields = event["schema"]["properties"]
            key, choice = next((k, o["const"]) for k, spec in fields.items()
                               for o in spec.get("oneOf", []) if "yellow" in o["title"].lower())
            answer = {k: event[k] for k in ("request_id", "session_id", "tool_call_id")}
            answer["content"] = {key: choice}
            out, err = proc.communicate((json.dumps(answer)+"\n").encode(), timeout=55)
            assert proc.returncode == 0, err
            done = json.loads(out)
            assert done["session_id"] == event["session_id"] and done["answered"] and done["stop_reason"] == "end_turn", done
            assert "yellow" in done["text"].lower() and "blue" not in done["text"].lower(), done
        finally:
            proc.kill()
print("AGY question, exact form selection and model response verified.")
