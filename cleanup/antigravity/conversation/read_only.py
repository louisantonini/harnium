"""Read-only antigravity conversation commands leave no residue in fixtures, siblings, or project."""
MEMBERS = ["session.activity", "session.metadata", "subagents.list", "subagents.activity"]

import json
from pathlib import Path
import tempfile
from filesystem_fixture import reader


def write_transcript(brain: Path, session: str, steps: list[dict]) -> None:
    log = brain / session / ".system_generated/logs/transcript.jsonl"
    log.parent.mkdir(parents=True, exist_ok=True)
    log.write_text("".join(json.dumps(s) + "\n" for s in steps))


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    project = root / "project"
    brain = root / "brain"
    project.mkdir()
    (project / "marker.txt").write_text("untouched\n")

    parent_id = "00000000-0000-4000-8000-000000000001"
    sibling_id = "00000000-0000-4000-8000-000000000002"
    child_id = "00000000-0000-4000-8000-000000000003"

    write_transcript(brain, parent_id, [
        {"step_index": 0, "type": "USER_INPUT", "source": "USER", "status": "DONE", "created_at": "2026-12-20T00:00:00Z"},
        {"step_index": 1, "type": "PLANNER_RESPONSE", "source": "MODEL", "status": "DONE", "created_at": "2026-12-20T00:00:01Z", "model": "gemini-4-hydrogen"},
    ])
    write_transcript(brain, sibling_id, [
        {"step_index": 0, "type": "USER_INPUT", "source": "USER", "status": "DONE", "created_at": "2026-12-20T00:00:00Z"},
    ])
    write_transcript(brain, child_id, [
        {"step_index": 0, "type": "PLANNER_RESPONSE", "source": "MODEL", "status": "DONE", "created_at": "2026-12-20T00:00:02Z", "model": "gemini-4-hydrogen"},
    ])
    reg = brain / parent_id / ".system_generated/subagents" / f"{child_id}.json"
    reg.parent.mkdir(parents=True, exist_ok=True)
    reg.write_text(json.dumps({"conversationId": child_id, "state": "SUBAGENT_STATE_COMPLETED", "spawnStepIndex": 1}))

    read = reader("antigravity", root, project)
    session = ["--brain", brain, "--session"]
    parent = ["--brain", brain, "--parent", parent_id]
    assert read("conversation", "metadata", *session, parent_id)["step_count"] == 2
    assert len(read("conversation", "activity", *session, parent_id, "--limit", "1")["steps"]) == 1
    listing = read("conversation", "subagent", "list", *parent)
    assert [c["id"] for c in listing["children"]] == [child_id]
    child = read("conversation", "subagent", "activity", *parent, "--child", child_id)
    assert child["child"] == child_id and len(child["steps"]) == 1
    read("conversation", "activity", *session, parent_id, "--limit", "0", fail=True)
    read("conversation", "metadata", *session, f"../{sibling_id}", fail=True)
    read("conversation", "subagent", "activity", *parent, "--child", sibling_id, fail=True)
    assert read("conversation", "metadata", *session, sibling_id)["step_count"] == 1
