"""Verify Claude PostToolUseFailure and PreToolUse refusal distinction in a disposable home."""

EVENTS = ['hook.PostToolUseFailure']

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


class ReadProbe(Messages):
    def tool_request(self, body):
        conversation = json.dumps(body.get("messages", []))
        if "read-probe" in conversation and "tool_result" not in conversation:
            return "Read", dict(file_path=str(self.server.target))
        return None


def tool_results(req):
    return [
        block
        for message in req.get("messages", [])
        if isinstance(message.get("content"), list)
        for block in message["content"]
        if block.get("type") == "tool_result" and block.get("tool_use_id") == "toolu_probe"
    ]


def check_rejected_inputs(home, env):
    non_exec = home / "non-exec-hook"
    non_exec.write_text("#!/usr/bin/env python3\n")
    non_exec.chmod(0o600)
    requests.clear()
    bad_exec = subprocess.run(
        [*harnctl, "cli", "launch", "--on", "PostToolUseFailure", non_exec,
         "--", "-p", "--", "read-probe"],
        env=env, cwd=home, timeout=20, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert bad_exec.returncode != 0 and not requests, (bad_exec.returncode, bad_exec.stderr, requests)

    exec_hook = home / "exec-hook"
    exec_hook.write_text("#!/usr/bin/env python3\n")
    exec_hook.chmod(0o700)
    conflict = subprocess.run(
        [*harnctl, "cli", "launch", "--on", "PostToolUseFailure", exec_hook,
         "--", "--settings={}", "-p", "--", "read-probe"],
        env=env, cwd=home, timeout=20, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert conflict.returncode != 0 and not requests, (conflict.returncode, conflict.stderr, requests)
    print("PostToolUseFailure launch validation rejected non-executable handlers and --settings conflicts.")


def check_failure_and_refusal(home, env, server):
    present = home / "present.txt"
    present.write_text("fixture-present-content\n")
    missing = home / "missing.txt"
    assert not missing.exists()

    hook = home / "tool-failure-hook"
    hook.write_text("""#!/usr/bin/env python3
import json, sys
from pathlib import Path

event = json.load(sys.stdin)
""" + hook_observer() + """
name = event["hook_event_name"]
assert name in ("PreToolUse", "PostToolUse", "PostToolUseFailure"), name
assert Path(event["cwd"]).resolve() == Path.cwd()
assert event["tool_name"] == "Read", event
assert event["tool_use_id"] == "toolu_probe", event

record = {
    "event": name,
    "tool_name": event["tool_name"],
    "tool_use_id": event["tool_use_id"],
    "file_path": event["tool_input"]["file_path"],
}
if name == "PostToolUseFailure":
    record["error"] = event.get("error")
    record["is_interrupt"] = event.get("is_interrupt")
with (Path.cwd() / "events.jsonl").open("a") as fh:
    fh.write(json.dumps(record) + "\\n")

mode = (Path.cwd() / "hook.mode").read_text().strip()
if name == "PreToolUse" and mode in ("pre-refusal", "pre-refusal-missing"):
    print(json.dumps({"hookSpecificOutput": {
        "hookEventName": "PreToolUse",
        "permissionDecision": "deny",
        "permissionDecisionReason": "fixture-pre-veto",
    }}))
elif name == "PostToolUseFailure" and mode == "fail-context":
    print(json.dumps({"hookSpecificOutput": {
        "hookEventName": "PostToolUseFailure",
        "additionalContext": "fixture-failure-context",
    }}))
""")
    hook.chmod(0o700)

    log = home / "events.jsonl"
    mode_file = home / "hook.mode"

    cases = [
        ("control-ok", present),
        ("fail-observe", missing),
        ("fail-context", missing),
        ("pre-refusal", present),
        ("pre-refusal-missing", missing),
    ]

    for mode, target in cases:
        requests.clear()
        if log.exists():
            log.unlink()
        mode_file.write_text(mode)
        server.target = target

        result = subprocess.run(
            [*harnctl, "cli", "launch",
             "--on", "PreToolUse", hook,
             "--on", "PostToolUse", hook,
             "--on", "PostToolUseFailure", hook,
             "--", "-p", "--tools", "Read", "--allowedTools", "Read",
             "--", f"read-probe {mode}"],
            env=env, cwd=home, timeout=30, stdin=subprocess.DEVNULL, capture_output=True, text=True)
        assert result.returncode == 0 and "local-ok" in result.stdout, (mode, result.stderr, result.stdout)

        entries = [json.loads(line) for line in log.read_text().splitlines()]
        names = [entry["event"] for entry in entries]
        assert all(entry["file_path"] == str(target) for entry in entries), (mode, entries)

        follow_ups = [r for r in requests if tool_results(r)]
        assert follow_ups, f"No tool_result follow-up reached the local endpoint for {mode}"
        follow_payload = json.dumps(follow_ups[-1].get("messages", []))
        results = tool_results(follow_ups[-1])
        assert len(results) == 1, (mode, results)
        result_text = json.dumps(results[-1])

        if mode == "control-ok":
            assert names == ["PreToolUse", "PostToolUse"], (mode, entries)
            assert not results[-1].get("is_error"), results
            assert "fixture-present-content" in result_text, result_text
            assert "fixture-failure-context" not in follow_payload, follow_payload
            assert "fixture-pre-veto" not in follow_payload, follow_payload
        elif mode == "fail-observe":
            assert names == ["PreToolUse", "PostToolUseFailure"], (mode, entries)
            failure = entries[-1]
            assert isinstance(failure["error"], str) and "File does not exist" in failure["error"], failure
            assert failure["is_interrupt"] is False, failure
            assert results[-1].get("is_error") is True, results
            assert "File does not exist" in result_text, result_text
            assert "fixture-failure-context" not in follow_payload, follow_payload
            assert "fixture-pre-veto" not in follow_payload, follow_payload
        elif mode == "fail-context":
            assert names == ["PreToolUse", "PostToolUseFailure"], (mode, entries)
            failure = entries[-1]
            assert isinstance(failure["error"], str) and "File does not exist" in failure["error"], failure
            assert failure["is_interrupt"] is False, failure
            assert results[-1].get("is_error") is True, results
            assert "File does not exist" in result_text, result_text
            assert "fixture-failure-context" in follow_payload, follow_payload
            assert "fixture-pre-veto" not in follow_payload, follow_payload
        else:
            assert names == ["PreToolUse"], (mode, entries)
            assert results[-1].get("is_error") is True, results
            assert "fixture-pre-veto" in result_text, result_text
            assert "fixture-present-content" not in result_text, result_text
            assert "File does not exist" not in result_text, result_text
            assert "fixture-failure-context" not in follow_payload, follow_payload

    print(
        "PostToolUseFailure observed Read failure and delivered additionalContext to model input, "
        "while PreToolUse refusal prevented execution without firing PostToolUseFailure."
    )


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
    check_rejected_inputs(home, env)
    check_failure_and_refusal(home, env, server)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), ReadProbe) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp).resolve(), server)
        finally:
            server.shutdown()
