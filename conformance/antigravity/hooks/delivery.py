"""Authenticated native hook checks in disposable AGY workspaces."""

EVENTS = ["SessionStart.injectSteps", "PreInvocation.injectSteps"]
REQUIRES = ["account"]

import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
import time

cli = [Path(sys.argv[1]).resolve(), "antigravity", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]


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
    trace = Path(sys.argv[2]).resolve()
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
if k=='PreInvocation' and v.get('invocationNum')==1 and not (root/'veto').exists():
    import time
    (root/'ready').write_text(v['conversationId'])
    for _ in range(150):
        if (root/'instruction').exists():
            sid,text=json.loads((root/'instruction').read_text())
            if sid==v['conversationId']:
                r={'injectSteps':[{'systemMessage':{'systemMessage':text}}]}
            break
        time.sleep(0.05)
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
        create = ["hook-config", "create", "--project", project]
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
        args_turn = ["acp", "turn", "start", "--project", project, "--model", "gemini-4-hydrogen", "--effort", "low", "--text", prompt]
        if veto:
            turn = run(*args_turn)
        else:
            with subprocess.Popen([*cli, *args_turn], cwd=root, env=dict(os.environ, BROWSER="/usr/bin/false"),
                                  stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
                try:
                    deadline = time.monotonic() + 45
                    while not (root / "ready").exists() and proc.poll() is None and time.monotonic() < deadline:
                        time.sleep(0.05)
                    sid = (root / "ready").read_text()
                    steering = secrets.token_hex(7)
                    message = f"Also append this confirmation string to the requested response: {steering}"
                    tmp = root / "pending"
                    tmp.write_text(json.dumps([sid, message]))
                    tmp.rename(root / "instruction")
                    out, err = proc.communicate(timeout=50)
                    assert not proc.returncode, err
                    turn = json.loads(out)["result"]
                    assert sid == turn["session_id"] and steering in turn["text"], turn
                finally:
                    proc.kill()
        rows = [json.loads(line) for line in log.read_text().splitlines()]
        current = [r for r in rows if r[1] == turn["session_id"]]
        names = [r[0] for r in current]
        assert set(["SessionStart", "PreInvocation", "PostInvocation", "Stop", "PreToolUse"]) <= set(names), rows
        if not veto:
            assert names.count("Stop") == 1 and names.index("PostToolUse") < names.index("PreInvocation", names.index("PreInvocation")+1) < names.index("Stop"), names
        assert current[0][2] == "gemini-4-hydrogen-low", current
        assert secret in turn["text"], turn
        assert (file_token in turn["text"]) == (not veto), turn
        assert ("PostToolUse" in names) == (not veto), current
    with trace.open("a") as out:
        for event in EVENTS:
            print(json.dumps(dict(harness="antigravity", namespace="hooks", event=event)), file=out)
print("AGY workspace hooks, effective model, injected context and tool veto verified.")
