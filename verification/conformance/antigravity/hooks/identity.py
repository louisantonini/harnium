"""Correlate child session startup with its parent and persisted child transcript."""
EVENTS = ["conversation.identity"]
REQUIRES = ["account", "child"]

import json
from pathlib import Path
import sys
from verification.fixtures.antigravity.child import fixture

_, parent, child, _, records, starts, _ = fixture()
events = [r for r in records if r["conversationId"] == child]
assert parent != child and events[0] == starts[0]
assert all(r["rootConversationId"] == parent for r in events)
assert events[-1]["hookEventName"] == "Stop" and events[-1]["fullyIdle"] is True
with Path(sys.argv[2]).open("a") as trace:
    print(json.dumps(dict(harness="antigravity", namespace="hooks", event="conversation.identity")), file=trace)
