"""Verify a native PreToolUse decision against a disposable local file."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
from http.server import ThreadingHTTPServer

sys.dont_write_bytecode = True
from fixture import Messages, requests, harnctl


class WriteProbe(Messages):
    def tool_request(self, body):
        conversation = json.dumps(body.get("messages", []))
        if "write-probe" in conversation and "tool_result" not in conversation:
            return "Write", dict(file_path=str(self.server.target), content="probe-ok")
        return None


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
    hook = home / "intercept"
    hook.write_text("""#!/usr/bin/env python3
import json, sys
from pathlib import Path
event = json.load(sys.stdin)
target = Path(event["tool_input"]["file_path"])
assert target.parent == Path.cwd() and event["tool_name"] == "Write"
assert event["hook_event_name"] == "PreToolUse" and not target.exists()
target.with_suffix(".seen").write_text(event["tool_name"])
print(json.dumps({"hookSpecificOutput":{"hookEventName":"PreToolUse",
    "permissionDecision":target.stem,"permissionDecisionReason":"fixture-decision"}}))
""")
    hook.chmod(0o700)
    for decision in ("allow", "deny"):
        requests.clear()
        server.target = home / (decision + ".txt")
        result = subprocess.run([*harnctl, "launch", "--on", "PreToolUse", hook,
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
        else:
            assert server.target.read_text().strip() == "probe-ok"
            assert not results[-1].get("is_error"), results
    print("PreToolUse allowed the control write and vetoed the second write before execution.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), WriteProbe) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp).resolve(), server)
        finally:
            server.shutdown()
