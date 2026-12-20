"""Compare a real parent's metadata and latest activity with its recorded steps."""
MEMBERS = ["session.activity", "session.metadata"]
REQUIRES = ["account", "child"]

import json
from child import fixture

invoke, parent, child, brain, *_ = fixture()
args = ["--brain", brain, "--session", parent]
file = brain / parent / ".system_generated/logs/transcript.jsonl"
steps = [json.loads(line) for line in file.read_text().splitlines() if line.strip()]
assert steps
metadata = json.loads(invoke("conversation", "metadata", *args))["result"]
activity = json.loads(invoke("conversation", "activity", *args, "--limit", "2"))["result"]
assert metadata["session"] == activity["session"] == parent
assert metadata["step_count"] == len(steps)
assert metadata["model"] == next((r["model"] for r in reversed(steps) if r.get("model")), None)
assert metadata["last_step"] == activity["steps"][-1]
assert [s["step"] for s in activity["steps"]] == [s["step_index"] for s in steps[-2:]]
invoke("conversation", "activity", *args, "--limit", "0", fail=True)
invoke("conversation", "metadata", "--brain", brain, "--session", "../" + child, fail=True)
