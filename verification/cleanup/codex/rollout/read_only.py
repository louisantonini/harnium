"""Verify rollout session identity inspection is read-only across normal, failure, and fresh invocations."""
MEMBERS = ["session.rollout.identity"]

import json
from pathlib import Path
import tempfile
from verification.fixtures.filesystem_fixture import reader


with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    project = root / "project"
    project.mkdir()
    sessions = root / ".codex" / "sessions" / "2026" / "01" / "01"
    sessions.mkdir(parents=True)

    tid = "019d0000-0000-7000-8000-000000000001"
    target = sessions / f"rollout-2026-01-01T00-00-00-{tid}.jsonl"
    target.write_text(
        json.dumps({"timestamp": "2026-01-01T00:00:00.000Z", "type": "session_meta", "payload": {"id": tid}}) + "\n",
        encoding="utf-8",
    )

    sibling = sessions / "rollout-2026-01-01T00-00-00-019d0000-0000-7000-8000-000000000002.jsonl"
    sibling.write_text(
        json.dumps({"timestamp": "2026-01-01T00:00:00.000Z", "type": "session_meta", "payload": {"id": "019d0000-0000-7000-8000-000000000002"}}) + "\n",
        encoding="utf-8",
    )

    bad = sessions / "malformed.jsonl"
    bad.write_text("{not-json\n", encoding="utf-8")

    proj_file = project / "note.txt"
    proj_file.write_text("untouched\n", encoding="utf-8")

    read = reader("codex", root, project)
    args = ["rollout", "session", "identity", "--file"]
    expected = {"thread_id": tid, "file": str(target)}
    assert read(*args, target) == expected
    read(*args, sessions / "missing.jsonl", fail=True)
    read(*args, bad, fail=True)
    assert read(*args, target) == expected
