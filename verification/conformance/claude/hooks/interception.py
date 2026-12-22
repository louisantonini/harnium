"""Verify native UserPromptSubmit and PreToolUse interception in a disposable home."""

EVENTS = ['hook.PreToolUse', 'hook.UserPromptSubmit']

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
from http.server import ThreadingHTTPServer

sys.dont_write_bytecode = True
from verification.fixtures.claude.fixture import hook_observer, Messages, requests, harnctl


class WriteProbe(Messages):
    def tool_request(self, body):
        conversation = json.dumps(body.get("messages", []))
        if "write-probe" in conversation and "tool_result" not in conversation:
            return "Write", dict(file_path=str(self.server.target), content="probe-ok")
        return None


def check_prompt_veto(home, env):
    hook = home / "prompt-intercept"
    hook.write_text("""#!/usr/bin/env python3
import json, sys
from pathlib import Path
event = json.load(sys.stdin)
""" + hook_observer() + """
assert event["hook_event_name"] == "UserPromptSubmit"
assert Path(event["cwd"]).resolve() == Path.cwd()
prompt = event["prompt"]
(Path.cwd() / "prompt.seen").write_text(prompt)
if prompt == "context-probe":
    print(json.dumps({"hookSpecificOutput": {"hookEventName": "UserPromptSubmit",
                                             "additionalContext": "prompt-delivery-marker"}}))
elif prompt == "block-probe":
    print(json.dumps({"decision": "block", "reason": "fixture-prompt-veto"}))
""")
    hook.chmod(0o700)
    seen = home / "prompt.seen"
    for prompt in ("allow-probe", "context-probe", "block-probe"):
        requests.clear()
        if seen.exists():
            seen.unlink()
        result = subprocess.run([*harnctl, "cli", "launch", "--on", "UserPromptSubmit", hook,
                                 "--", "-p", "--", prompt], env=env, cwd=home, timeout=30,
                                stdin=subprocess.DEVNULL, capture_output=True, text=True)
        assert result.returncode == 0, (prompt, result.stderr, result.stdout)
        assert seen.read_text() == prompt
        if prompt == "block-probe":
            assert not requests, f"Blocked prompt reached the local endpoint: {requests}"
            assert "fixture-prompt-veto" in result.stdout and "local-ok" not in result.stdout, result.stdout
        else:
            assert "local-ok" in result.stdout, (result.stderr, result.stdout)
            inputs = [json.dumps(r.get("messages", [])) for r in requests if prompt in json.dumps(r.get("messages", []))]
            assert inputs and all(("prompt-delivery-marker" in body) == (prompt == "context-probe") for body in inputs)
    print("UserPromptSubmit verified control, context delivery and veto.")


def check(home, server):
    config = home / ".claude"
    config.mkdir()
    env = dict(PATH=os.environ["PATH"], HOME=str(home), TMPDIR=str(home),
               CLAUDE_CONFIG_DIR=str(config), ANTHROPIC_AUTH_TOKEN="local-test",
               ANTHROPIC_BASE_URL=f"http://127.0.0.1:{server.server_port}",
               DISABLE_AUTOUPDATER="1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1")
    (config / ".claude.json").write_text(json.dumps(dict(
        hasCompletedOnboarding=True, theme="dark",
        projects={str(home): dict(hasTrustDialogAccepted=True)})))
    check_prompt_veto(home, env)
    hook = home / "intercept"
    hook.write_text("""#!/usr/bin/env python3
import json, sys
from pathlib import Path
event = json.load(sys.stdin)
""" + hook_observer() + """
target = Path(event["tool_input"]["file_path"])
assert target.parent == Path.cwd() and event["tool_name"] == "Write"
assert event["hook_event_name"] == "PreToolUse" and not target.exists()
target.with_suffix(".seen").write_text(event["tool_name"])
output = {"hookEventName": "PreToolUse",
          "permissionDecision": "allow" if target.stem == "revise" else target.stem,
          "permissionDecisionReason": "fixture-decision"}
if target.stem == "revise":
    output["updatedInput"] = {"file_path": str(target.with_name("revised.txt")),
                              "content": "revised-ok"}
print(json.dumps({"hookSpecificOutput": output}))
""")
    hook.chmod(0o700)
    for decision in ("allow", "deny", "revise"):
        requests.clear()
        server.target = home / (decision + ".txt")
        result = subprocess.run([*harnctl, "cli", "launch", "--on", "PreToolUse", hook,
                                 "--", "-p", "--tools", "Write", "--allowedTools", "Write",
                                 "--", "write-probe"], env=env, cwd=home, timeout=30,
                                stdin=subprocess.DEVNULL, capture_output=True, text=True)
        assert result.returncode == 0 and "local-ok" in result.stdout, (result.stderr, result.stdout)
        assert server.target.with_suffix(".seen").read_text() == "Write"
        results = [block for r in requests for m in r.get("messages", [])
                   if isinstance(m.get("content"), list) for block in m["content"]
                   if block.get("tool_use_id") == "toolu_probe"]
        assert results, "No tool result reached the local endpoint"
        if decision == "deny":
            assert not server.target.exists() and results[-1].get("is_error"), results
            assert "fixture-decision" in json.dumps(results[-1]), results
        elif decision == "revise":
            revised = home / "revised.txt"
            assert not server.target.exists() and revised.read_text().strip() == "revised-ok"
            assert not results[-1].get("is_error") and str(revised) in json.dumps(results[-1]), results
        else:
            assert server.target.read_text().strip() == "probe-ok"
            assert not results[-1].get("is_error"), results
    print("PreToolUse allowed the control write, vetoed the second write and applied revised input.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), WriteProbe) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp).resolve(), server)
        finally:
            server.shutdown()
