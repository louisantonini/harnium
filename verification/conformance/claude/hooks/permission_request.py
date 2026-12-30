"""Verify native PermissionRequest interception (allow, deny with message, updatedInput) in a disposable home."""

EVENTS = ['hook.PermissionRequest']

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
        if "perm-write-probe" in conversation and "tool_result" not in conversation:
            return "Write", dict(file_path=str(self.server.target), content="perm-original")
        return None


def check_rejected_inputs(home, env):
    non_exec = home / "non-exec-perm"
    non_exec.write_text("#!/usr/bin/env python3\n")
    non_exec.chmod(0o600)
    requests.clear()
    bad_exec = subprocess.run(
        [*harnctl, "cli", "launch", "--on", "PermissionRequest", non_exec,
         "--", "-p", "--", "perm-rejected"],
        env=env, cwd=home, timeout=20, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert bad_exec.returncode != 0 and not requests, (bad_exec.returncode, bad_exec.stderr, requests)

    exec_hook = home / "exec-perm"
    exec_hook.write_text("#!/usr/bin/env python3\n")
    exec_hook.chmod(0o700)
    native_conflict = subprocess.run(
        [*harnctl, "cli", "launch", "--on", "PermissionRequest", exec_hook,
         "--", "--settings={}", "-p", "--", "perm-rejected"],
        env=env, cwd=home, timeout=20, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert native_conflict.returncode != 0 and not requests, (
        native_conflict.returncode, native_conflict.stderr, requests)

    settings_file = home / "extra-settings.json"
    settings_file.write_text("{}")
    flag_conflict = subprocess.run(
        [*harnctl, "cli", "launch", "--settings", settings_file, "--on", "PermissionRequest", exec_hook,
         "--", "-p", "--", "perm-rejected"],
        env=env, cwd=home, timeout=20, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert flag_conflict.returncode != 0 and not requests, (
        flag_conflict.returncode, flag_conflict.stderr, requests)

    bad_event = subprocess.run(
        [*harnctl, "cli", "launch", "--on", "Permission-Request", exec_hook,
         "--", "-p", "--", "perm-rejected"],
        env=env, cwd=home, timeout=20, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert bad_event.returncode != 0 and not requests, (
        bad_event.returncode, bad_event.stderr, requests)
    print("PermissionRequest launch validation rejected non-executable handlers, invalid events and --settings conflicts.")


def check_interception(home, env, server):
    # Control run without PermissionRequest hook and without --allowedTools: Write must not execute.
    requests.clear()
    server.target = home / "control-unapproved.txt"
    control = subprocess.run(
        [*harnctl, "cli", "launch", "--", "-p", "--tools", "Write", "--", "perm-write-probe"],
        env=env, cwd=home, timeout=30, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert control.returncode == 0 and "local-ok" in control.stdout, (control.returncode, control.stderr, control.stdout)
    assert not server.target.exists(), "Unapproved Write executed without PermissionRequest hook"
    control_results = [
        block for r in requests for m in r.get("messages", [])
        if isinstance(m.get("content"), list) for block in m["content"]
        if block.get("tool_use_id") == "toolu_probe"
    ]
    assert control_results and control_results[-1].get("is_error"), control_results

    hook = home / "permission-request-hook"
    hook.write_text("""#!/usr/bin/env python3
import json, sys
from pathlib import Path
event = json.load(sys.stdin)
""" + hook_observer() + """
assert event["hook_event_name"] == "PermissionRequest"
assert Path(event["cwd"]).resolve() == Path.cwd()
assert event["tool_name"] == "Write"
target = Path(event["tool_input"]["file_path"])
assert target.parent == Path.cwd() and not target.exists()
target.with_suffix(".seen").write_text(json.dumps(event))
mode = target.stem
if mode == "allow":
    decision = {"behavior": "allow"}
elif mode == "deny":
    decision = {"behavior": "deny", "message": "fixture-permission-request-deny"}
elif mode == "revise":
    decision = {
        "behavior": "allow",
        "updatedInput": {
            "file_path": str(target.with_name("revised.txt")),
            "content": "perm-revised-ok"
        }
    }
else:
    raise AssertionError(f"unexpected mode: {mode}")
print(json.dumps({
    "hookSpecificOutput": {
        "hookEventName": "PermissionRequest",
        "decision": decision
    }
}))
""")
    hook.chmod(0o700)

    for mode in ("allow", "deny", "revise"):
        requests.clear()
        server.target = home / f"{mode}.txt"
        result = subprocess.run(
            [*harnctl, "cli", "launch", "--on", "PermissionRequest", hook,
             "--", "-p", "--tools", "Write", "--output-format", "json", "--", "perm-write-probe"],
            env=env, cwd=home, timeout=30, stdin=subprocess.DEVNULL, capture_output=True, text=True)
        assert result.returncode == 0, (mode, result.returncode, result.stderr, result.stdout)
        out = json.loads(result.stdout)
        sid = out["session_id"]
        assert sid and "local-ok" in out["result"], out

        seen = json.loads(server.target.with_suffix(".seen").read_text())
        assert seen["session_id"] == sid, (mode, sid, seen)
        assert isinstance(seen.get("prompt_id"), str) and seen["prompt_id"], seen
        assert isinstance(seen.get("permission_suggestions"), list), seen
        assert Path(seen["transcript_path"]).is_file(), seen

        results = [
            block for r in requests for m in r.get("messages", [])
            if isinstance(m.get("content"), list) for block in m["content"]
            if block.get("tool_use_id") == "toolu_probe"
        ]
        assert results, f"No tool result reached the local endpoint for {mode}"
        if mode == "allow":
            assert server.target.read_text().strip() == "perm-original"
            assert not results[-1].get("is_error"), results
        elif mode == "deny":
            assert not server.target.exists()
            assert results[-1].get("is_error"), results
            assert "fixture-permission-request-deny" in json.dumps(results[-1]), results
        elif mode == "revise":
            revised = home / "revised.txt"
            assert not server.target.exists()
            assert revised.read_text().strip() == "perm-revised-ok"
            assert not results[-1].get("is_error") and str(revised) in json.dumps(results[-1]), results

    print("PermissionRequest verified: control denial, allow, deny with message and updatedInput revision passed.")


def check(home, server):
    config = home / ".claude"
    config.mkdir()
    env = dict(
        PATH=os.environ["PATH"], HOME=str(home), TMPDIR=str(home),
        CLAUDE_CONFIG_DIR=str(config), ANTHROPIC_AUTH_TOKEN="local-test",
        ANTHROPIC_BASE_URL=f"http://127.0.0.1:{server.server_port}",
        DISABLE_AUTOUPDATER="1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1")
    (config / ".claude.json").write_text(json.dumps(dict(
        hasCompletedOnboarding=True, theme="dark",
        projects={str(home): dict(hasTrustDialogAccepted=True)})))
    check_rejected_inputs(home, env)
    check_interception(home, env, server)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), WriteProbe) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp).resolve(), server)
        finally:
            server.shutdown()
