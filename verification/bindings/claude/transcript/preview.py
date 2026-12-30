"""Discover and read a local Claude transcript without an installed harness."""
import json
from pathlib import Path
import re
import subprocess
import tempfile
from verification.fixtures.claude.fixture import harnctl

MEMBERS = ["session.index", "session.text"]

with tempfile.TemporaryDirectory() as work:
    home = Path(work).resolve()
    project = home / ".claude" / "projects" / re.sub("[^a-zA-Z0-9]", "-", str(home))
    project.mkdir(parents=True)
    sid = "12345678-1234-1234-1234-123456789012"
    body = "x" * 140000
    row = dict(sessionId=sid, type="user", cwd=str(home), message=dict(role="user", content=body))
    (project / f"{sid}.jsonl").write_text(json.dumps(row) + "\n")

    def read(*args):
        return json.loads(subprocess.check_output(
            [*harnctl, "transcript", "session", *args], env=dict(HOME=str(home), PATH=str(home)),
            cwd=home, timeout=15, stdin=subprocess.DEVNULL))["result"]

    page = read("index", "--all-projects", "--prompt-chars", "8")
    assert page["next"] is None and not page["partial"]
    entry, = page["rows"]
    assert entry["id"] == sid and entry["prompt_truncated"] and entry["first_prompt"] == body[:8]
    text = read("text", "--project", home, "--session", sid)
    assert text == {"messages": [{"user": True, "text": body}], "partial": False}
