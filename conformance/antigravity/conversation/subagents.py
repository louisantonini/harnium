import json
from child import fixture

REQUIRES = ["account", "child"]
MEMBERS = ["subagents.list", "subagents.activity"]

invoke, parent, child, brain, *_ = fixture()
target = ["--brain", brain, "--parent", parent]
listing = json.loads(invoke("conversation", "subagent", "list", *target))["result"]
assert listing["parent"] == parent and [c["id"] for c in listing["children"]] == [child]
assert listing["children"][0]["registry_state"].startswith("SUBAGENT_STATE_")
result = json.loads(invoke("conversation", "subagent", "activity", *target, "--child", child, "--limit", "1"))["result"]
assert result["parent"] == parent and result["child"] == child
step, = result["steps"]
assert step["source"] == "MODEL" and step["status"] == "DONE" and step["model"].startswith("gemini-4-hydrogen")
invoke("conversation", "subagent", "activity", *target, "--child", parent, fail=True)
invoke("conversation", "subagent", "activity", *target, "--child", "../" + child, fail=True)
invoke("conversation", "subagent", "activity", *target, "--child", child, "--limit", "0", fail=True)
