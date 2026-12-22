import json
import uuid
from verification.fixtures.antigravity.child import fixture

REQUIRES = ["account", "child"]
MEMBERS = ["subagents.events"]

invoke, parent, child, _, records, child_starts, payload = fixture()
foreign = dict(child_starts[0], rootConversationId=str(uuid.uuid4()), conversationId=str(uuid.uuid4()))
lines = invoke("hooks", "subagent", "events", "--root", parent, data=json.dumps(foreign)+"\n"+payload).splitlines()
rows = [json.loads(line)["result"] for line in lines]
lifecycle = {"SessionStart", "PreInvocation", "PostInvocation", "Stop"}
expected = [
    dict(root=parent, child=child, event=r["hookEventName"], model=r["modelName"],
         invocation=r["invocationNum"], fully_idle=r["fullyIdle"])
    for r in records if r["rootConversationId"] == parent and r["conversationId"] == child
    and r["hookEventName"] in lifecycle
]
assert rows == expected, (rows, expected)
names = [r["event"] for r in rows]
assert set(names) == lifecycle and names[0] == "SessionStart" and names[-1] == "Stop", names
assert rows[-1]["fully_idle"] is True
invoke("hooks", "subagent", "events", "--root", parent, data="invalid\n", fail=True)
