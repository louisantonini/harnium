"""Verify native PostToolUse and Stop lifecycle effects in a disposable home."""

EVENTS = ['hook.PostToolUse', 'hook.Stop']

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


class LifecycleProbe(Messages):
    def tool_request(self, body):
        conversation = json.dumps(body.get("messages", []))
        if "post-tool-probe" in conversation and "tool_result" not in conversation:
            return "Write", dict(file_path=str(self.server.target), content="probe-ok")
        return None

    def reply_text(self, body):
        conversation = json.dumps(body.get("messages", []))
        if "stop-probe" in conversation:
            if "fixture-stop-block" in conversation:
                return "after-stop-block"
            if "fixture-stop-context" in conversation:
                return "after-stop-context"
            return "first-stop"
        return "local-ok"

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        requests.append(body)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        def event(kind, **fields):
            data = json.dumps(dict(type=kind, **fields))
            self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())

        event("message_start", message=dict(id="msg_test", type="message", role="assistant",
              model=body["model"], content=[], usage=dict(input_tokens=8, output_tokens=0)))
        tool = self.tool_request(body)
        if tool:
            name, payload = tool
            event("content_block_start", index=0, content_block=dict(
                type="tool_use", id="toolu_probe", name=name, input={}))
            event("content_block_delta", index=0, delta=dict(
                type="input_json_delta", partial_json=json.dumps(payload)))
        else:
            event("content_block_start", index=0, content_block=dict(type="text", text=""))
            event("content_block_delta", index=0, delta=dict(type="text_delta", text=self.reply_text(body)))
        event("content_block_stop", index=0)
        event("message_delta", delta=dict(stop_reason="tool_use" if tool else "end_turn", stop_sequence=None),
              usage=dict(output_tokens=1))
        event("message_stop")


def check_post_tool_use(home, env, server):
    hook = home / "post-tool"
    hook.write_text("""#!/usr/bin/env python3
import json, sys
from pathlib import Path
event = json.load(sys.stdin)
""" + hook_observer() + """
target = Path(event["tool_input"]["file_path"])
assert event["hook_event_name"] == "PostToolUse"
assert event["tool_name"] == "Write"
assert event["tool_use_id"] == "toolu_probe"
assert target.parent == Path.cwd() and target.read_text().strip() == "probe-ok"
assert event.get("tool_response")
target.with_suffix(".seen").write_text(event["tool_name"])
mode = target.stem
if mode == "context":
    print(json.dumps({"hookSpecificOutput": {
        "hookEventName": "PostToolUse",
        "additionalContext": "fixture-post-context",
    }}))
elif mode == "block":
    print(json.dumps({"decision": "block", "reason": "fixture-post-feedback"}))
""")
    hook.chmod(0o700)
    for mode in ("observe", "context", "block"):
        requests.clear()
        server.target = home / f"{mode}.txt"
        result = subprocess.run([*harnctl, "cli", "launch", "--on", "PostToolUse", hook,
                                 "--", "-p", "--tools", "Write", "--allowedTools", "Write",
                                 "--", "post-tool-probe"], env=env, cwd=home, timeout=30,
                                stdin=subprocess.DEVNULL, capture_output=True, text=True)
        assert result.returncode == 0 and "local-ok" in result.stdout, (mode, result.stderr, result.stdout)
        assert server.target.read_text().strip() == "probe-ok"
        assert server.target.with_suffix(".seen").read_text() == "Write"
        follow_up = [r for r in requests if "tool_result" in json.dumps(r.get("messages", []))]
        assert follow_up, f"No post-tool follow-up request reached the local endpoint for {mode}"
        payload = json.dumps(follow_up[-1].get("messages", []))
        tool_results = [block for m in follow_up[-1].get("messages", [])
                        if isinstance(m.get("content"), list) for block in m["content"]
                        if block.get("tool_use_id") == "toolu_probe"]
        assert tool_results and not tool_results[-1].get("is_error"), follow_up[-1]
        if mode == "observe":
            assert "fixture-post-context" not in payload and "fixture-post-feedback" not in payload, payload
        elif mode == "context":
            assert "fixture-post-context" in payload, payload
        else:
            assert "fixture-post-feedback" in payload, payload
    print("PostToolUse observed Write completion and delivered additionalContext and block feedback to model input.")


def check_stop(home, env):
    hook = home / "stop-hook"
    hook.write_text("""#!/usr/bin/env python3
import json, sys
from pathlib import Path
event = json.load(sys.stdin)
""" + hook_observer() + """
assert event["hook_event_name"] == "Stop"
assert Path(event["cwd"]).resolve() == Path.cwd()
log = Path.cwd() / "stop.log"
with log.open("a") as fh:
    fh.write(json.dumps({
        "active": event["stop_hook_active"],
        "last": event.get("last_assistant_message"),
    }) + "\\n")
mode = (Path.cwd() / "stop.mode").read_text().strip()
if not event["stop_hook_active"]:
    if mode == "block":
        print(json.dumps({"decision": "block", "reason": "fixture-stop-block"}))
    elif mode == "context":
        print(json.dumps({"hookSpecificOutput": {
            "hookEventName": "Stop",
            "additionalContext": "fixture-stop-context",
        }}))
""")
    hook.chmod(0o700)
    log = home / "stop.log"
    mode_file = home / "stop.mode"
    for mode in ("allow", "block", "context"):
        requests.clear()
        if log.exists():
            log.unlink()
        mode_file.write_text(mode)
        result = subprocess.run([*harnctl, "cli", "launch", "--on", "Stop", hook,
                                 "--", "-p", "--", f"stop-probe {mode}"], env=env, cwd=home, timeout=30,
                                stdin=subprocess.DEVNULL, capture_output=True, text=True)
        assert result.returncode == 0, (mode, result.stderr, result.stdout)
        entries = [json.loads(line) for line in log.read_text().splitlines()]
        model_requests = [r for r in requests if "stop-probe" in json.dumps(r.get("messages", []))]
        if mode == "allow":
            assert len(entries) == 1 and entries[0]["active"] is False, entries
            assert entries[0]["last"] == "first-stop", entries
            assert len(model_requests) == 1, len(model_requests)
            assert "first-stop" in result.stdout, result.stdout
        elif mode == "block":
            assert len(entries) == 2, entries
            assert entries[0] == {"active": False, "last": "first-stop"}, entries
            assert entries[1] == {"active": True, "last": "after-stop-block"}, entries
            assert len(model_requests) == 2, len(model_requests)
            assert "fixture-stop-block" in json.dumps(model_requests[-1].get("messages", [])), model_requests[-1]
            assert "after-stop-block" in result.stdout, result.stdout
        else:
            assert len(entries) == 2, entries
            assert entries[0] == {"active": False, "last": "first-stop"}, entries
            assert entries[1] == {"active": True, "last": "after-stop-context"}, entries
            assert len(model_requests) == 2, len(model_requests)
            assert "fixture-stop-context" in json.dumps(model_requests[-1].get("messages", [])), model_requests[-1]
            assert "after-stop-context" in result.stdout, result.stdout
    print("Stop allowed the control turn to end and continued turns with block feedback and additionalContext.")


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
    check_post_tool_use(home, env, server)
    check_stop(home, env)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), LifecycleProbe) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp).resolve(), server)
        finally:
            server.shutdown()
