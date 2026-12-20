"""Read-only persisted transcript messages leave no residue across valid, paged, filtered, and failing runs."""

MEMBERS = ["session.messages"]

import json
from pathlib import Path
import sys
import tempfile

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from filesystem_fixture import reader, snapshot


def encode_project(path: Path) -> str:
    return "".join(c if (c.isascii() and c.isalnum()) else "-" for c in str(path))


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp).resolve()
    project = root / "project"
    other = root / "other"
    project.mkdir(mode=0o700)
    other.mkdir(mode=0o700)
    (project / "marker.txt").write_text("keep\n")

    sid = "11111111-1111-4111-8111-111111111111"
    agent_id = "a1111111111111111"
    proj_store = root / ".claude" / "projects" / encode_project(project)
    sub_dir = proj_store / sid / "subagents"
    sub_dir.mkdir(parents=True)

    (proj_store / f"{sid}.jsonl").write_text(
        json.dumps({"type": "user", "uuid": "u1", "parentUuid": None, "sessionId": sid, "message": {"role": "user", "content": "hi"}}) + "\n"
        + json.dumps({"type": "assistant", "uuid": "a1", "parentUuid": "u1", "sessionId": sid, "message": {"role": "assistant", "content": [{"type": "text", "text": "ok"}]}}) + "\n"
    )
    (sub_dir / f"agent-{agent_id}.jsonl").write_text(
        json.dumps({"type": "user", "uuid": "cu1", "parentUuid": None, "sessionId": sid, "agentId": agent_id, "isSidechain": True, "message": {"role": "user", "content": "go"}}) + "\n"
        + json.dumps({"type": "assistant", "uuid": "ca1", "parentUuid": "cu1", "sessionId": sid, "agentId": agent_id, "isSidechain": True, "message": {"role": "assistant", "content": [{"type": "text", "text": "done"}]}}) + "\n"
    )

    read = reader("claude", root, project)
    root_res = read("transcript", "session", "messages", "--project", project, sid)
    assert len(root_res["records"]) == 2
    child_res = read("transcript", "session", "messages", "--project", project, "--agent", agent_id, "--type", "assistant", "--limit", "1", sid)
    assert len(child_res["records"]) == 1

    before = snapshot(root)
    read("transcript", "session", "messages", "--project", other, sid, fail=True)
    read("transcript", "session", "messages", "--project", project, "--agent", "missing", sid, fail=True)
    read("transcript", "session", "messages", "--project", project, "--agent", "../escape", sid, fail=True)
    assert snapshot(root) == before
    assert read("transcript", "session", "messages", "--project", project, sid) == root_res
