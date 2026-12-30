"""Verify native SubagentStart and SubagentStop lifecycle effects in a disposable home."""

EVENTS = ['hook.SubagentStart', 'hook.SubagentStop']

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


class SubagentProbe(Messages):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        requests.append(body)
        conversation = json.dumps(body.get("messages", []))
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        def event(kind, **fields):
            data = json.dumps(dict(type=kind, **fields))
            self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())

        event("message_start", message=dict(
            id=f"msg_{len(requests)}", type="message", role="assistant",
            model=body["model"], content=[], usage=dict(input_tokens=8, output_tokens=0)))

        if "parent-subagent-probe" in conversation and "tool_result" not in conversation:
            event("content_block_start", index=0, content_block=dict(
                type="tool_use", id="toolu_agent", name="Agent", input={}))
            event("content_block_delta", index=0, delta=dict(
                type="input_json_delta", partial_json=json.dumps({
                    "description": "fixture subagent",
                    "prompt": "subagent-task-body",
                    "run_in_background": False,
                })))
            stop_reason = "tool_use"
        elif "subagent-task-body" in conversation and "parent-subagent-probe" not in conversation:
            if "fixture-subagent-stop-block" in conversation:
                reply = "subagent-after-stop-block"
            elif "fixture-subagent-stop-context" in conversation:
                reply = "subagent-after-stop-context"
            else:
                reply = "subagent-first-reply"
            event("content_block_start", index=0, content_block=dict(type="text", text=""))
            event("content_block_delta", index=0, delta=dict(type="text_delta", text=reply))
            stop_reason = "end_turn"
        else:
            event("content_block_start", index=0, content_block=dict(type="text", text=""))
            event("content_block_delta", index=0, delta=dict(type="text_delta", text="parent-done"))
            stop_reason = "end_turn"

        event("content_block_stop", index=0)
        event("message_delta", delta=dict(stop_reason=stop_reason, stop_sequence=None),
              usage=dict(output_tokens=1))
        event("message_stop")


def partition_requests():
    parent_follow_ups = []
    subagent_requests = []
    for req in requests:
        payload = json.dumps(req.get("messages", []))
        if "subagent-task-body" in payload and "parent-subagent-probe" not in payload:
            subagent_requests.append(req)
        elif "parent-subagent-probe" in payload and "tool_result" in payload:
            parent_follow_ups.append(req)
    return subagent_requests, parent_follow_ups


def agent_tool_results(req):
    return [
        block
        for message in req.get("messages", [])
        if isinstance(message.get("content"), list)
        for block in message["content"]
        if block.get("type") == "tool_result" and block.get("tool_use_id") == "toolu_agent"
    ]


def check_rejected_inputs(home, env):
    non_exec = home / "non-exec-hook"
    non_exec.write_text("#!/usr/bin/env python3\n")
    non_exec.chmod(0o600)
    requests.clear()
    bad_exec = subprocess.run(
        [*harnctl, "cli", "launch", "--on", "SubagentStart", non_exec,
         "--", "-p", "--", "parent-subagent-probe"],
        env=env, cwd=home, timeout=20, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert bad_exec.returncode != 0 and not requests, (bad_exec.returncode, bad_exec.stderr, requests)

    exec_hook = home / "exec-hook"
    exec_hook.write_text("#!/usr/bin/env python3\n")
    exec_hook.chmod(0o700)
    conflict = subprocess.run(
        [*harnctl, "cli", "launch", "--on", "SubagentStop", exec_hook,
         "--", "--settings={}", "-p", "--", "parent-subagent-probe"],
        env=env, cwd=home, timeout=20, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert conflict.returncode != 0 and not requests, (conflict.returncode, conflict.stderr, requests)
    print("Subagent hook launch validation rejected non-executable handlers and --settings conflicts.")


def check_subagent_start(home, env):
    hook = home / "subagent-start"
    hook.write_text("""#!/usr/bin/env python3
import json, sys
from pathlib import Path
event = json.load(sys.stdin)
""" + hook_observer() + """
assert event["hook_event_name"] == "SubagentStart"
assert Path(event["cwd"]).resolve() == Path.cwd()
assert event.get("agent_id")
assert event.get("agent_type") == "general-purpose"
with (Path.cwd() / "subagent-start.log").open("a") as fh:
    fh.write(json.dumps({
        "session_id": event["session_id"],
        "agent_id": event["agent_id"],
        "agent_type": event["agent_type"],
    }) + "\\n")
mode = (Path.cwd() / "subagent-start.mode").read_text().strip()
if mode == "context":
    print(json.dumps({"hookSpecificOutput": {
        "hookEventName": "SubagentStart",
        "additionalContext": "fixture-subagent-start-context",
    }}))
""")
    hook.chmod(0o700)
    log = home / "subagent-start.log"
    mode_file = home / "subagent-start.mode"

    for mode in ("observe", "context"):
        requests.clear()
        if log.exists():
            log.unlink()
        mode_file.write_text(mode)
        result = subprocess.run(
            [*harnctl, "cli", "launch", "--on", "SubagentStart", hook,
             "--", "-p", "--tools", "Agent", "--allowedTools", "Agent",
             "--", f"parent-subagent-probe start-{mode}"],
            env=env, cwd=home, timeout=30, stdin=subprocess.DEVNULL, capture_output=True, text=True)
        assert result.returncode == 0 and "parent-done" in result.stdout, (mode, result.stderr, result.stdout)
        entries = [json.loads(line) for line in log.read_text().splitlines()]
        assert len(entries) == 1, (mode, entries)
        agent_id = entries[0]["agent_id"]

        subagent_reqs, parent_follow_ups = partition_requests()
        assert len(subagent_reqs) == 1, (mode, len(subagent_reqs))
        assert len(parent_follow_ups) == 1, (mode, len(parent_follow_ups))

        subagent_payload = json.dumps(subagent_reqs[0].get("messages", []))
        parent_payload = json.dumps(parent_follow_ups[0].get("messages", []))
        tool_results = agent_tool_results(parent_follow_ups[0])
        assert tool_results and not tool_results[-1].get("is_error"), tool_results
        tool_result_text = json.dumps(tool_results[-1])
        assert "subagent-first-reply" in tool_result_text and agent_id in tool_result_text, tool_result_text
        assert "fixture-subagent-start-context" not in parent_payload, parent_payload

        if mode == "observe":
            assert "fixture-subagent-start-context" not in subagent_payload, subagent_payload
        else:
            assert "fixture-subagent-start-context" in subagent_payload, subagent_payload

    print("SubagentStart observed Agent subagent start and delivered additionalContext to subagent model input.")


def check_subagent_stop(home, env):
    hook = home / "subagent-stop"
    hook.write_text("""#!/usr/bin/env python3
import json, sys
from pathlib import Path
event = json.load(sys.stdin)
""" + hook_observer() + """
assert event["hook_event_name"] == "SubagentStop"
assert Path(event["cwd"]).resolve() == Path.cwd()
assert event.get("agent_id")
assert event.get("agent_type") == "general-purpose"
transcript = Path(event["agent_transcript_path"])
assert transcript.is_file() and event["agent_id"] in transcript.name, event["agent_transcript_path"]
with (Path.cwd() / "subagent-stop.log").open("a") as fh:
    fh.write(json.dumps({
        "agent_id": event["agent_id"],
        "active": event["stop_hook_active"],
        "last": event.get("last_assistant_message"),
    }) + "\\n")
mode = (Path.cwd() / "subagent-stop.mode").read_text().strip()
if not event["stop_hook_active"]:
    if mode == "block":
        print(json.dumps({"decision": "block", "reason": "fixture-subagent-stop-block"}))
    elif mode == "context":
        print(json.dumps({"hookSpecificOutput": {
            "hookEventName": "SubagentStop",
            "additionalContext": "fixture-subagent-stop-context",
        }}))
""")
    hook.chmod(0o700)
    log = home / "subagent-stop.log"
    mode_file = home / "subagent-stop.mode"

    for mode in ("allow", "block", "context"):
        requests.clear()
        if log.exists():
            log.unlink()
        mode_file.write_text(mode)
        result = subprocess.run(
            [*harnctl, "cli", "launch", "--on", "SubagentStop", hook,
             "--", "-p", "--tools", "Agent", "--allowedTools", "Agent",
             "--", f"parent-subagent-probe stop-{mode}"],
            env=env, cwd=home, timeout=30, stdin=subprocess.DEVNULL, capture_output=True, text=True)
        assert result.returncode == 0 and "parent-done" in result.stdout, (mode, result.stderr, result.stdout)
        entries = [json.loads(line) for line in log.read_text().splitlines()]
        subagent_reqs, parent_follow_ups = partition_requests()
        assert len(parent_follow_ups) == 1, (mode, len(parent_follow_ups))
        tool_results = agent_tool_results(parent_follow_ups[0])
        assert tool_results and not tool_results[-1].get("is_error"), tool_results
        tool_result_text = json.dumps(tool_results[-1])
        parent_payload = json.dumps(parent_follow_ups[0].get("messages", []))
        assert "fixture-subagent-stop-block" not in parent_payload, parent_payload
        assert "fixture-subagent-stop-context" not in parent_payload, parent_payload

        if mode == "allow":
            assert len(entries) == 1, entries
            assert entries[0]["active"] is False and entries[0]["last"] == "subagent-first-reply", entries
            assert len(subagent_reqs) == 1, len(subagent_reqs)
            assert "subagent-first-reply" in tool_result_text, tool_result_text
            assert entries[0]["agent_id"] in tool_result_text, tool_result_text
        elif mode == "block":
            assert len(entries) == 2, entries
            assert entries[0]["agent_id"] == entries[1]["agent_id"], entries
            assert entries[0]["active"] is False and entries[0]["last"] == "subagent-first-reply", entries
            assert entries[1]["active"] is True and entries[1]["last"] == "subagent-after-stop-block", entries
            assert len(subagent_reqs) == 2, len(subagent_reqs)
            assert "fixture-subagent-stop-block" in json.dumps(subagent_reqs[-1].get("messages", [])), subagent_reqs[-1]
            assert "subagent-after-stop-block" in tool_result_text, tool_result_text
            assert "subagent-first-reply" not in tool_result_text, tool_result_text
            assert entries[0]["agent_id"] in tool_result_text, tool_result_text
        else:
            assert len(entries) == 2, entries
            assert entries[0]["agent_id"] == entries[1]["agent_id"], entries
            assert entries[0]["active"] is False and entries[0]["last"] == "subagent-first-reply", entries
            assert entries[1]["active"] is True and entries[1]["last"] == "subagent-after-stop-context", entries
            assert len(subagent_reqs) == 2, len(subagent_reqs)
            assert "fixture-subagent-stop-context" in json.dumps(subagent_reqs[-1].get("messages", [])), subagent_reqs[-1]
            assert "subagent-after-stop-context" in tool_result_text, tool_result_text
            assert "subagent-first-reply" not in tool_result_text, tool_result_text
            assert entries[0]["agent_id"] in tool_result_text, tool_result_text

    print("SubagentStop allowed control stop and continued subagent turns with block feedback and additionalContext.")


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
    check_subagent_start(home, env)
    check_subagent_stop(home, env)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), SubagentProbe) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp).resolve(), server)
        finally:
            server.shutdown()
