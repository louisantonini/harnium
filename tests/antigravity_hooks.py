"""Authenticated native hook checks in disposable AGY workspaces."""
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile

cli = [Path(sys.argv[1]).resolve(), "antigravity", "--trace=" + sys.argv[2]]


def run(*args, fail=False):
    p = subprocess.run([*cli, *args], cwd=root, env=dict(os.environ, BROWSER="/usr/bin/false"),
                       stdin=subprocess.DEVNULL, capture_output=True, timeout=100)
    if fail:
        assert p.returncode and not p.stdout
        return
    assert not p.returncode, p.stderr
    return json.loads(p.stdout)["result"]


with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    handler = root / "hook's executable"
    log = root / "events"
    secret = secrets.token_hex(6)
    handler.write_text("""#!/usr/bin/env python3
import json,sys,pathlib
v=json.load(sys.stdin)
k=v['hookEventName']
root=pathlib.Path(__file__).parent
with (root/'events').open('a') as f:
    print(json.dumps([k,v['conversationId'],v.get('modelName'),v.get('toolCall',{}).get('name')]),file=f)
r={}
if k=='SessionStart':
    r={'injectSteps':[{'systemMessage':{'systemMessage':'The verification token is """ + secret + """.'}}]}
if k=='PreToolUse' and (root/'veto').exists():
    r={'decision':'deny','reason':'read denied'}
print(json.dumps(r))
""")
    handler.chmod(0o700)
    events = ["session-start", "pre-invocation", "post-invocation", "pre-tool-use", "post-tool-use", "stop"]
    args = [v for k in events for v in ("--" + k, handler)]
    for veto in [False, True]:
        project = root / str(veto)
        project.mkdir()
        file_token = secrets.token_hex(6)
        (project / "example.txt").write_text(file_token)
        if veto:
            (root / "veto").touch()
        create = ["hooks", "create", "--project", project]
        run(*create, fail=True)
        run(*create, "--stop", project, fail=True)
        result = run(*create, *args)
        path = project / ".agents/hooks.json"
        assert Path(result["path"]) == path
        original = path.read_bytes()
        run(*create, "--stop", handler, fail=True)
        assert path.read_bytes() == original
        prompt = ("Use the read_file tool exactly once to read example.txt. Do not use any other tool or retry. "
                  "Reply with the verification token from the system message, then the file contents or DENIED if blocked.")
        turn = run("turn", "start", "--project", project, "--model", "gemini-4-hydrogen", "--effort", "low", "--text", prompt)
        rows = [json.loads(line) for line in log.read_text().splitlines()]
        current = [r for r in rows if r[1] == turn["session_id"]]
        names = [r[0] for r in current]
        assert set(["SessionStart", "PreInvocation", "PostInvocation", "Stop", "PreToolUse"]) <= set(names), rows
        assert current[0][2] == "gemini-4-hydrogen-low", current
        assert secret in turn["text"], turn
        assert (file_token in turn["text"]) == (not veto), turn
        assert ("PostToolUse" in names) == (not veto), current
print("AGY workspace hooks, effective model, injected context and tool veto verified.")
