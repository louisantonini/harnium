"""Compare a real parent's metadata and latest activity with its recorded steps."""
MEMBERS = ['session.activity']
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
assert metadata["step_count"] == activity["total_steps"] == len(steps)
assert activity["limit"] == 2
assert activity["truncated"] is (len(steps) > 2)
assert activity["omitted_steps"] == max(0, len(steps) - 2)
assert activity["truncation_reason"] == ("tail_limit" if len(steps) > 2 else None)
assert metadata["model"] == next((r["model"] for r in reversed(steps) if r.get("model")), None)
assert metadata["last_step"] == activity["steps"][-1]
assert [s["step"] for s in activity["steps"]] == [s["step_index"] for s in steps[-2:]]
for got, raw in zip(activity["steps"], steps[-2:]):
    assert got["input_tokens"] == raw.get("input_tokens")
    assert got["output_tokens"] == raw.get("output_tokens")
    assert got["cache_read_tokens"] == raw.get("cache_read_tokens")
    assert got["truncated_fields"] == (raw.get("truncated_fields") or [])
    assert [tc["name"] for tc in got["tool_calls"]] == [tc["name"] for tc in (raw.get("tool_calls") or [])]
invoke("conversation", "activity", *args, "--limit", "0", fail=True)
invoke("conversation", "metadata", "--brain", brain, "--session", "../" + child, fail=True)
