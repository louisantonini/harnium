"""Shared scenario for Antigravity subagent listing and activity checks."""

import json
from verification.fixtures.antigravity.child import fixture

invoke, parent, child, brain, *_ = fixture()
target = ["--brain", brain, "--parent", parent]
listing = json.loads(invoke("conversation", "subagent", "list", *target))["result"]
raw = json.loads((brain / parent / ".system_generated" / "subagents" / f"{child}.json").read_text())
assert listing["parent"] == parent and [c["id"] for c in listing["children"]] == [child]
entry = listing["children"][0]
assert entry["registry_state"] == raw["state"] and entry["registry_state"].startswith("SUBAGENT_STATE_")
assert entry["spawn_step"] == raw.get("spawnStepIndex")
raw_desc = raw.get("subagentDescriptor")
assert entry["descriptor"] == (
    {"type_name": raw_desc.get("typeName"), "role": raw_desc.get("role")} if raw_desc is not None else None
)
assert entry["workspace_uris"] == raw.get("workspaceUris")
assert entry["omitted_fields"] == []
result = json.loads(invoke("conversation", "subagent", "activity", *target, "--child", child, "--limit", "1"))["result"]
assert result["parent"] == parent and result["child"] == child
step, = result["steps"]
assert step["source"] == "MODEL" and step["status"] == "DONE" and step["model"].startswith("gemini-4-hydrogen")
invoke("conversation", "subagent", "activity", *target, "--child", parent, fail=True)
invoke("conversation", "subagent", "activity", *target, "--child", "../" + child, fail=True)
invoke("conversation", "subagent", "activity", *target, "--child", child, "--limit", "0", fail=True)
