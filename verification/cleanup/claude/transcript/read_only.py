"""Read-only transcript inspection leaves no residue across normal, failure, and fresh invocations."""

MEMBERS = [
    "session.message.origin",
    "session.message.lineage",
    "session.turn.settings",
]

import json
from pathlib import Path
import tempfile
from verification.fixtures.filesystem_fixture import reader


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp).resolve()
    project = root / "project"
    project.mkdir()
    (project / "marker.txt").write_text("keep-unchanged\n")

    claude_dir = root / ".claude"
    proj_dir = claude_dir / "projects" / "synthetic-proj"
    proj_dir.mkdir(parents=True)

    target = proj_dir / "session-a.jsonl"
    sibling = proj_dir / "session-b.jsonl"

    rows = [
        {"type": "user", "uuid": "u1", "parentUuid": None, "origin": {"kind": "user"}},
        {
            "type": "assistant",
            "uuid": "a1",
            "parentUuid": "u1",
            "effort": "low",
            "message": {"model": "claude-sonnet-4-20250514"},
        },
        {"type": "user", "uuid": "u2", "parentUuid": "a1", "origin": {"kind": "peer"}},
        {"type": "permission-mode", "uuid": "p1", "parentUuid": "u1", "permissionMode": "plan"},
    ]
    target.write_text("".join(json.dumps(r) + "\n" for r in rows))
    sibling.write_text(json.dumps({"type": "user", "uuid": "s1", "parentUuid": None}) + "\n")

    read = reader("claude", root, project)
    origin = read("transcript", "message", "origin", "--file", target)
    assert [row["origin_kind"] for row in origin["entries"]] == ["user", "peer"]
    assert len(read("transcript", "message", "lineage", "--file", target)["messages"]) == 4
    settings = read("transcript", "turn", "settings", "--file", target)
    assert any(e.get("effort") == "low" for e in settings["entries"])
    for args in [("message", "origin"), ("message", "lineage"), ("turn", "settings")]:
        read("transcript", *args, "--file", proj_dir / "missing.jsonl", fail=True)
    assert read("transcript", "message", "origin", "--file", target) == origin
