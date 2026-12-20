"""One disposable AGY parent and a single Hydrogen child. Requires an authenticated CLI."""

import json
import os
from pathlib import Path
import subprocess
import sys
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

    return invoke, parent, child, brain, records, child_starts, payload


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
    subprocess.run([*cli, "hook-config", "create", "--project", project, *args], cwd=root,
                   capture_output=True, timeout=15, check=True)
    token = "SAIL" + uuid.uuid4().hex[:8]
    prompt = ("Use invoke_subagent once to start exactly one Gemini Hydrogen (Low) child in the inherited workspace. "
              f'Its only task: "Reply exactly {token}. No tools, edits or delegation." '
              "Wait for completion and relay the result. No swarm, shell or other tools.")
    proc = subprocess.run([*cli, "acp", "turn", "start", "--project", project, "--model", "gemini-4-hydrogen",
                           "--effort", "low", "--text", prompt], cwd=root, env=dict(os.environ, BROWSER="/usr/bin/false"),
                          timeout=130, capture_output=True, stdin=subprocess.DEVNULL, check=True)
    return root / "events", json.loads(proc.stdout)["result"]["session_id"], token


def fixture():
    binary, trace, events, parent, token = sys.argv[1:]
    return check([binary, "antigravity", f"--trace={trace}"], Path(events), parent, token)
