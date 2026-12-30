"""Read-only antigravity conversation commands leave no residue in fixtures, siblings, or project."""
MEMBERS = [
    "session.activity",
    "session.metadata",
    "subagents.list",
    "subagents.activity",
    "subagents.transcript",
    "subagents.messages",
]

import json
from pathlib import Path
import tempfile
from verification.fixtures.filesystem_fixture import reader


def write_transcript(brain: Path, session: str, steps: list[dict]) -> None:
    for name in ("transcript.jsonl", "transcript_full.jsonl"):
        log = brain / session / f".system_generated/logs/{name}"
        log.parent.mkdir(parents=True, exist_ok=True)
        log.write_text("".join(json.dumps(s) + "\n" for s in steps))


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp).resolve()
    project = root / "project"
    other_project = root / "other"
    brain = root / "brain"
    project.mkdir()
    other_project.mkdir()
    (project / "marker.txt").write_text("untouched\n")

    parent_id = "00000000-0000-4000-8000-000000000001"
    sibling_id = "00000000-0000-4000-8000-000000000002"
    child_id = "00000000-0000-4000-8000-000000000003"
    msg_id = "00000000-0000-4000-8000-000000000004"

    write_transcript(brain, parent_id, [
        {"step_index": 0, "type": "USER_INPUT", "source": "USER", "status": "DONE", "created_at": "2026-12-20T00:00:00Z"},
        {"step_index": 1, "type": "PLANNER_RESPONSE", "source": "MODEL", "status": "DONE", "created_at": "2026-12-20T00:00:01Z", "model": "gemini-4-hydrogen"},
    ])
    write_transcript(brain, sibling_id, [
        {"step_index": 0, "type": "USER_INPUT", "source": "USER", "status": "DONE", "created_at": "2026-12-20T00:00:00Z"},
    ])
    write_transcript(brain, child_id, [
        {"step_index": 0, "type": "SYSTEM_MESSAGE", "source": "SYSTEM", "status": "DONE", "created_at": "2026-12-20T00:00:01Z",
         "content": f"<SYSTEM_MESSAGE>\n[Message] timestamp=2026-12-20T00:00:01Z sender={parent_id} priority=MESSAGE_PRIORITY_HIGH content=TASK_1\n</SYSTEM_MESSAGE>"},
        {"step_index": 1, "type": "PLANNER_RESPONSE", "source": "MODEL", "status": "DONE", "created_at": "2026-12-20T00:00:02Z", "model": "gemini-4-hydrogen", "content": "DONE_1"},
    ])
    reg = brain / parent_id / ".system_generated/subagents" / f"{child_id}.json"
    reg.parent.mkdir(parents=True, exist_ok=True)
    reg.write_text(json.dumps({
        "conversationId": child_id,
        "subagentDescriptor": {"typeName": "self", "role": "Worker"},
        "state": "SUBAGENT_STATE_COMPLETED",
        "spawnStepIndex": 1,
        "workspaceUris": [project.as_uri(), Path("/var/empty").resolve(strict=True).as_uri()],
    }))
    msg_dir = brain / child_id / ".system_generated/messages"
    msg_dir.mkdir(parents=True, exist_ok=True)
    (msg_dir / f"{msg_id}.json").write_text(json.dumps({
        "id": msg_id,
        "sender": parent_id,
        "recipient": child_id,
        "priority": "MESSAGE_PRIORITY_HIGH",
        "timestamp": "2026-12-20T00:00:01Z",
        "content": "TASK_1",
    }))
    (msg_dir / "read.json").write_text(json.dumps({msg_id: True}))

    read = reader("antigravity", root, project)
    session = ["--brain", brain, "--session"]
    parent = ["--brain", brain, "--parent", parent_id]
    scoped = ["--brain", brain, "--project", project, "--parent", parent_id, "--child", child_id]
    assert read("conversation", "metadata", *session, parent_id)["step_count"] == 2
    assert len(read("conversation", "activity", *session, parent_id, "--limit", "1")["steps"]) == 1
    listing = read("conversation", "subagent", "list", *parent)
    assert [c["id"] for c in listing["children"]] == [child_id]
    assert listing["children"][0]["descriptor"] == {"type_name": "self", "role": "Worker"}
    child = read("conversation", "subagent", "activity", *parent, "--child", child_id)
    assert child["child"] == child_id and len(child["steps"]) == 2
    transcript = read("conversation", "subagent", "transcript", *scoped)
    assert transcript["child"] == child_id and len(transcript["steps"]) == 2
    messages = read("conversation", "subagent", "messages", *scoped)
    assert messages["child"] == child_id and len(messages["messages"]) == 1

    read("conversation", "activity", *session, parent_id, "--limit", "0", fail=True)
    read("conversation", "metadata", *session, f"../{sibling_id}", fail=True)
    read("conversation", "subagent", "activity", *parent, "--child", sibling_id, fail=True)
    read("conversation", "subagent", "transcript", "--brain", brain, "--project", other_project, "--parent", parent_id, "--child", child_id, fail=True)
    read("conversation", "subagent", "messages", "--brain", brain, "--project", project, "--parent", parent_id, "--child", sibling_id, fail=True)
    assert read("conversation", "metadata", *session, sibling_id)["step_count"] == 1
