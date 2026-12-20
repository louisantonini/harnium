"""One disposable AGY parent and a single Hydrogen child. Requires an authenticated CLI."""

MEMBERS = ['subagents.activity', 'subagents.events', 'subagents.list']
REQUIRES = ["account", "child"]

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import uuid


def check(cli, events, parent, token):
    payload = events.read_text()
    records = [json.loads(line) for line in payload.splitlines()]
    child_starts = [r for r in records if r["rootConversationId"] == parent and r["conversationId"] != parent
                    and r["hookEventName"] == "SessionStart"]
    assert len(child_starts) == 1
    child = child_starts[0]["conversationId"]
    assert child_starts[0]["modelName"].startswith("gemini-4-hydrogen")
    directory = Path(child_starts[0]["artifactDirectoryPath"])
    assert directory.name == child
    brain = directory.parent
    # Corroborate the exact child response independently of the metadata projections.
    transcript = directory / ".system_generated/logs/transcript.jsonl"
    assert any(step.get("source") == "MODEL" and step.get("content", "").strip() == token
               for step in map(json.loads, transcript.read_text().splitlines()))

    def invoke(*args, data="", fail=False):
        result = subprocess.run([*cli, *args], input=data, capture_output=True, text=True, timeout=15)
        if fail:
            assert result.returncode and not result.stdout
            return
        assert result.returncode == 0, result.stderr
        assert all(secret not in result.stdout for secret in [token, "lastUserInput", "transcriptPath", str(brain)])
        return result.stdout

    target = ["--brain", brain, "--parent", parent]
    listing = json.loads(invoke("files", "subagent", "list", *target))["result"]
    assert listing["parent"] == parent and [c["id"] for c in listing["children"]] == [child]
    assert listing["children"][0]["registry_state"].startswith("SUBAGENT_STATE_")
    result = json.loads(invoke("files", "subagent", "activity", *target, "--child", child, "--limit", "1"))["result"]
    assert result["parent"] == parent and result["child"] == child
    step, = result["steps"]
    assert step["source"] == "MODEL" and step["status"] == "DONE" and step["model"].startswith("gemini-4-hydrogen")
    invoke("files", "subagent", "activity", *target, "--child", parent, fail=True)
    invoke("files", "subagent", "activity", *target, "--child", "../" + child, fail=True)
    invoke("files", "subagent", "activity", *target, "--child", child, "--limit", "0", fail=True)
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
    print("AGY direct child discovery, scoped transcript metadata and descendant hook lifecycle passed.")


def live(cli, root):
    project = root / "project"
    project.mkdir()
    handler = root / "observe"
    handler.write_text("""#!/usr/bin/env python3
import json,pathlib,sys
d=pathlib.Path(__file__).parent
v=json.load(sys.stdin)
keys=['conversationId','rootConversationId','hookEventName','invocationNum','fullyIdle','modelName','artifactDirectoryPath']
with (d/'events').open('a') as f:
    print(json.dumps({k:v.get(k) for k in keys}),file=f)
r={}
if v['hookEventName']=='PreToolUse':
    tool=v['toolCall']
    r={'decision':'deny','reason':'This fixture permits one Hydrogen child only.'}
    if (v['conversationId']==v['rootConversationId'] and tool['name']=='invoke_subagent'
        and 'hydrogen' in tool.get('args',{}).get('Model','').lower()):
        try:
            (d/'spawned').touch(exist_ok=False)
            r={}
        except FileExistsError:
            pass
print(json.dumps(r))
""")
    handler.chmod(0o700)
    args = [v for k in ("session-start", "pre-invocation", "post-invocation", "stop", "pre-tool-use")
            for v in ("--" + k, handler)]
    subprocess.run([*cli, "hooks", "create", "--project", project, *args], cwd=root,
                   capture_output=True, timeout=15, check=True)
    token = "SAIL" + uuid.uuid4().hex[:8]
    prompt = ("Use invoke_subagent once to start exactly one Gemini Hydrogen (Low) child in the inherited workspace. "
              f'Its only task: "Reply exactly {token}. No tools, edits or delegation." '
              "Wait for completion and relay the result. No swarm, shell or other tools.")
    proc = subprocess.run([*cli, "acp", "turn", "start", "--project", project, "--model", "gemini-4-hydrogen",
                           "--effort", "low", "--text", prompt], cwd=root, env=dict(os.environ, BROWSER="/usr/bin/false"),
                          timeout=130, capture_output=True, stdin=subprocess.DEVNULL, check=True)
    check(cli, root / "events", json.loads(proc.stdout)["result"]["session_id"], token)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work:
        live([Path(sys.argv[1]).resolve(), "antigravity", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])], Path(work).resolve())
