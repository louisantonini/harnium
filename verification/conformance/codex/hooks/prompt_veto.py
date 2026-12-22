"""Verify native Codex SessionStart invocation and UserPromptSubmit veto via stdio app-server."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import queue
import subprocess
import sys
import tempfile
import threading

sys.dont_write_bytecode = True

EVENTS = ["hooks.session_start.inject_context", "hooks.user_prompt_submit.inject_context", "hooks.user_prompt_submit.veto"]
EXPECTED_VERSION = "codex-cli " + os.environ["HARNCTL_TARGET_REVISION"]
TIMEOUT_SEC = 25


class LocalResponses(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(length) if length else b"{}"
        body = json.loads(raw.decode("utf-8"))
        if not self.path.endswith("/responses"):
            self.server.unexpected.append((self.path, body))
            self.send_response(404)
            self.end_headers()
            return
        with self.server.lock:
            self.server.requests.append(body)
            index = len(self.server.requests)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        def emit(payload):
            self.wfile.write(f"data: {json.dumps(payload)}\n\n".encode("utf-8"))
            self.wfile.flush()

        resp_id = f"resp-{index}"
        emit({"type": "response.created", "response": {"id": resp_id}})
        emit({
            "type": "response.output_item.done",
            "item": {
                "type": "message",
                "role": "assistant",
                "id": f"msg-{index}",
                "content": [{"type": "output_text", "text": "local-ok"}],
            },
        })
        emit({
            "type": "response.completed",
            "response": {
                "id": resp_id,
                "usage": {
                    "input_tokens": 8,
                    "input_tokens_details": None,
                    "output_tokens": 2,
                    "output_tokens_details": None,
                    "total_tokens": 10,
                },
            },
        })


class AppServerClient:
    def __init__(self, proc):
        self.proc = proc
        self.next_id = 1
        self.messages = queue.Queue()
        self.stderr_lines = []
        self._stdout_thread = threading.Thread(target=self._read_stdout, daemon=True)
        self._stderr_thread = threading.Thread(target=self._read_stderr, daemon=True)
        self._stdout_thread.start()
        self._stderr_thread.start()

    def _read_stdout(self):
        for line in self.proc.stdout:
            text = line.strip()
            if text:
                self.messages.put(json.loads(text))
        self.messages.put(None)

    def _read_stderr(self):
        for line in self.proc.stderr:
            self.stderr_lines.append(line.rstrip("\n"))

    def _send(self, payload):
        self.proc.stdin.write(json.dumps(payload) + "\n")
        self.proc.stdin.flush()

    def _next_message(self, timeout=TIMEOUT_SEC):
        try:
            msg = self.messages.get(timeout=timeout)
        except queue.Empty as exc:
            raise AssertionError(
                f"Timed out waiting for app-server message; stderr:\n{self.stderr()}"
            ) from exc
        if msg is None:
            raise AssertionError(
                f"app-server closed stdout unexpectedly (rc={self.proc.poll()}); stderr:\n{self.stderr()}"
            )
        return msg

    def request(self, method, params=None):
        req_id = self.next_id
        self.next_id += 1
        payload = {"jsonrpc": "2.0", "id": req_id, "method": method}
        if params is not None:
            payload["params"] = params
        self._send(payload)
        notifications = []
        while True:
            msg = self._next_message()
            if msg.get("id") == req_id and ("result" in msg or "error" in msg):
                if "error" in msg:
                    raise AssertionError(f"{method} failed: {msg['error']}; stderr:\n{self.stderr()}")
                return msg["result"], notifications
            notifications.append(msg)

    def notify(self, method, params=None):
        payload = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            payload["params"] = params
        self._send(payload)

    def read_until(self, predicate, initial=None):
        collected = list(initial or [])
        if any(predicate(msg) for msg in collected):
            return collected
        while True:
            msg = self._next_message()
            collected.append(msg)
            if predicate(msg):
                return collected

    def close(self):
        if self.proc.stdin and not self.proc.stdin.closed:
            self.proc.stdin.close()
        rc = self.proc.wait(timeout=TIMEOUT_SEC)
        self._stdout_thread.join(timeout=5)
        self._stderr_thread.join(timeout=5)
        assert rc == 0, f"app-server exited with {rc}; stderr:\n{self.stderr()}"

    def stderr(self):
        return "\n".join(self.stderr_lines)


def read_jsonl(path):
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]


def write_hooks_and_config(codex_home, project, port):
    session_log = codex_home / "session-start.jsonl"
    prompt_log = codex_home / "prompt-submit.jsonl"
    session_hook = codex_home / "session-start-hook.py"
    prompt_hook = codex_home / "user-prompt-submit-hook.py"

    session_hook.write_text(
        f"""#!/usr/bin/env python3
import json
from pathlib import Path
import sys

event = json.load(sys.stdin)
assert event["hook_event_name"] == "SessionStart", event
assert event["source"] == "startup", event
assert Path(event["cwd"]).resolve() == Path({json.dumps(str(project))}).resolve(), event
with Path({json.dumps(str(session_log))}).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(event) + "\\n")
print(json.dumps({{
    "hookSpecificOutput": {{
        "hookEventName": "SessionStart",
        "additionalContext": "session-start-context-probe",
    }}
}}))
""",
        encoding="utf-8",
    )
    session_hook.chmod(0o700)

    prompt_hook.write_text(
        f"""#!/usr/bin/env python3
import json
from pathlib import Path
import sys

event = json.load(sys.stdin)
assert event["hook_event_name"] == "UserPromptSubmit", event
assert Path(event["cwd"]).resolve() == Path({json.dumps(str(project))}).resolve(), event
with Path({json.dumps(str(prompt_log))}).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(event) + "\\n")
if event["prompt"] == "block-probe":
    print(json.dumps({{"decision": "block", "reason": "fixture-prompt-veto"}}))
else:
    print(json.dumps({{"hookSpecificOutput": {{"hookEventName": "UserPromptSubmit",
                                              "additionalContext": "prompt-only-marker"}}}}))
""",
        encoding="utf-8",
    )
    prompt_hook.chmod(0o700)

    session_cmd = json.dumps(f"{sys.executable} {session_hook}")
    prompt_cmd = json.dumps(f"{sys.executable} {prompt_hook}")
    (codex_home / "config.toml").write_text(
        f"""model = "mock-model"
model_provider = "mock_provider"
approval_policy = "never"
sandbox_mode = "read-only"
check_for_update_on_startup = false

[analytics]
enabled = false

[features]
hooks = true

[model_providers.mock_provider]
name = "Local mock responses provider"
base_url = "http://127.0.0.1:{port}/v1"
wire_api = "responses"
supports_websockets = false
request_max_retries = 0
stream_max_retries = 0

[[hooks.SessionStart]]
matcher = "^startup$"

[[hooks.SessionStart.hooks]]
type = "command"
command = {session_cmd}
timeout = 10

[[hooks.UserPromptSubmit]]

[[hooks.UserPromptSubmit.hooks]]
type = "command"
command = {prompt_cmd}
timeout = 10
""",
        encoding="utf-8",
    )
    return session_log, prompt_log


def hook_notifications(messages, method, event_name):
    return [
        m["params"]
        for m in messages
        if m.get("method") == method and m.get("params", {}).get("run", {}).get("eventName") == event_name
    ]


def assistant_texts(messages):
    texts = []
    for msg in messages:
        if msg.get("method") == "item/completed":
            item = msg.get("params", {}).get("item", {})
            if item.get("type") == "agentMessage":
                texts.append(item.get("text", ""))
        elif msg.get("method") == "item/agentMessage/delta":
            texts.append(msg.get("params", {}).get("delta", ""))
    return texts


def check(root, server):
    home = root / "home"
    codex_home = root / "codex_home"
    project = root / "project"
    home.mkdir()
    codex_home.mkdir()
    project.mkdir()

    env = {
        "PATH": os.environ["PATH"],
        "HOME": str(home),
        "TMPDIR": str(home),
        "CODEX_HOME": str(codex_home),
    }

    version = subprocess.run(
        ["codex", "--version"],
        cwd=project,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=10,
        check=True,
    ).stdout.strip()
    assert version == EXPECTED_VERSION, f"Expected {EXPECTED_VERSION}, got {version!r}"

    session_log, prompt_log = write_hooks_and_config(codex_home, project, server.server_port)

    proc = subprocess.Popen(
        ["codex", "app-server", "--listen", "stdio://", "--strict-config"],
        cwd=project,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        bufsize=1,
    )
    client = AppServerClient(proc)
    try:
        init_res, _ = client.request(
            "initialize",
            {
                "clientInfo": {"name": "harnctl-codex-hooks-test", "version": "0.1.0"},
                "capabilities": None,
            },
        )
        assert isinstance(init_res, dict) and init_res, init_res
        client.notify("initialized")

        thread_res, thread_notes = client.request(
            "thread/start",
            {
                "model": "mock-model",
                "modelProvider": "mock_provider",
                "cwd": str(project),
                "approvalPolicy": "never",
                "sandbox": "read-only",
                "config": {"bypass_hook_trust": True},
            },
        )
        thread_id = thread_res["thread"]["id"]
        assert thread_id, thread_res

        # Turn 1: control prompt should invoke SessionStart and allow UserPromptSubmit.
        allow_res, allow_notes = client.request(
            "turn/start",
            {
                "threadId": thread_id,
                "input": [{"type": "text", "text": "allow-probe"}],
            },
        )
        allow_turn_id = allow_res["turn"]["id"]
        allow_events = client.read_until(
            lambda m: m.get("method") == "turn/completed"
            and m.get("params", {}).get("turn", {}).get("id") == allow_turn_id,
            initial=thread_notes + allow_notes,
        )

        config_path = (codex_home / "config.toml").resolve()
        ss_started = hook_notifications(allow_events, "hook/started", "sessionStart")
        ss_completed = hook_notifications(allow_events, "hook/completed", "sessionStart")
        assert len(ss_started) == 1 and len(ss_completed) == 1, (ss_started, ss_completed)
        assert ss_completed[0]["threadId"] == thread_id
        assert ss_completed[0]["turnId"] == allow_turn_id
        assert ss_completed[0]["run"]["status"] == "completed", ss_completed[0]
        assert Path(ss_completed[0]["run"]["sourcePath"]).resolve() == config_path, ss_completed[0]
        assert any(
            entry.get("kind") == "context" and entry.get("text") == "session-start-context-probe"
            for entry in ss_completed[0]["run"].get("entries", [])
        ), ss_completed[0]

        ups_started = hook_notifications(allow_events, "hook/started", "userPromptSubmit")
        ups_completed = hook_notifications(allow_events, "hook/completed", "userPromptSubmit")
        assert len(ups_started) == 1 and len(ups_completed) == 1, (ups_started, ups_completed)
        assert ups_completed[0]["threadId"] == thread_id
        assert ups_completed[0]["turnId"] == allow_turn_id
        assert ups_completed[0]["run"]["status"] == "completed", ups_completed[0]
        assert Path(ups_completed[0]["run"]["sourcePath"]).resolve() == config_path, ups_completed[0]

        allow_done = allow_events[-1]["params"]["turn"]
        assert allow_done["status"] == "completed" and allow_done["error"] is None, allow_done

        session_entries = read_jsonl(session_log)
        assert len(session_entries) == 1, session_entries
        assert session_entries[0]["session_id"] == thread_id
        assert session_entries[0]["hook_event_name"] == "SessionStart"
        assert session_entries[0]["source"] == "startup"
        assert session_entries[0]["model"] == "mock-model"
        assert Path(session_entries[0]["cwd"]).resolve() == project

        prompt_entries = read_jsonl(prompt_log)
        assert len(prompt_entries) == 1, prompt_entries
        assert prompt_entries[0]["session_id"] == thread_id
        assert prompt_entries[0]["turn_id"] == allow_turn_id
        assert prompt_entries[0]["hook_event_name"] == "UserPromptSubmit"
        assert prompt_entries[0]["prompt"] == "allow-probe"

        with server.lock:
            allow_requests = list(server.requests)
            server.requests.clear()
        assert len(allow_requests) == 1, allow_requests
        request_blob = json.dumps(allow_requests[0]["input"])
        assert "prompt-only-marker" in request_blob
        assert "allow-probe" in request_blob, allow_requests[0]
        assert "session-start-context-probe" in request_blob, allow_requests[0]
        assert any("local-ok" in text for text in assistant_texts(allow_events)), allow_events

        # Turn 2: vetoed prompt must be blocked by UserPromptSubmit before any model request.
        veto_res, veto_notes = client.request(
            "turn/start",
            {
                "threadId": thread_id,
                "input": [{"type": "text", "text": "block-probe"}],
            },
        )
        veto_turn_id = veto_res["turn"]["id"]
        veto_events = client.read_until(
            lambda m: m.get("method") == "turn/completed"
            and m.get("params", {}).get("turn", {}).get("id") == veto_turn_id,
            initial=veto_notes,
        )

        assert not hook_notifications(veto_events, "hook/started", "sessionStart"), veto_events
        assert not hook_notifications(veto_events, "hook/completed", "sessionStart"), veto_events
        assert len(read_jsonl(session_log)) == 1, "SessionStart ran more than once"

        veto_started = hook_notifications(veto_events, "hook/started", "userPromptSubmit")
        veto_completed = hook_notifications(veto_events, "hook/completed", "userPromptSubmit")
        assert len(veto_started) == 1 and len(veto_completed) == 1, (veto_started, veto_completed)
        assert veto_completed[0]["threadId"] == thread_id
        assert veto_completed[0]["turnId"] == veto_turn_id
        assert veto_completed[0]["run"]["status"] == "blocked", veto_completed[0]
        assert any(
            entry.get("kind") == "feedback" and "fixture-prompt-veto" in entry.get("text", "")
            for entry in veto_completed[0]["run"].get("entries", [])
        ), veto_completed[0]

        prompt_entries = read_jsonl(prompt_log)
        assert len(prompt_entries) == 2, prompt_entries
        assert prompt_entries[1]["session_id"] == thread_id
        assert prompt_entries[1]["turn_id"] == veto_turn_id
        assert prompt_entries[1]["prompt"] == "block-probe"

        veto_done = veto_events[-1]["params"]["turn"]
        assert veto_done["status"] == "completed" and veto_done["error"] is None, veto_done
        assert veto_done["items"] == [], veto_done

        with server.lock:
            veto_requests = list(server.requests)
        assert not veto_requests, f"Blocked prompt reached the local endpoint: {veto_requests}"
        assert not any("local-ok" in text for text in assistant_texts(veto_events)), veto_events

        # Thread without bypass_hook_trust must skip untrusted user hooks rather than executing them.
        untrusted_res, untrusted_thread_notes = client.request(
            "thread/start",
            {
                "model": "mock-model",
                "modelProvider": "mock_provider",
                "cwd": str(project),
                "approvalPolicy": "never",
                "sandbox": "read-only",
            },
        )
        untrusted_thread_id = untrusted_res["thread"]["id"]
        untrusted_turn_res, untrusted_turn_notes = client.request(
            "turn/start",
            {
                "threadId": untrusted_thread_id,
                "input": [{"type": "text", "text": "block-probe"}],
            },
        )
        untrusted_turn_id = untrusted_turn_res["turn"]["id"]
        untrusted_events = client.read_until(
            lambda m: m.get("method") == "turn/completed"
            and m.get("params", {}).get("turn", {}).get("id") == untrusted_turn_id,
            initial=untrusted_thread_notes + untrusted_turn_notes,
        )
        assert not hook_notifications(untrusted_events, "hook/started", "sessionStart"), untrusted_events
        assert not hook_notifications(untrusted_events, "hook/started", "userPromptSubmit"), untrusted_events
        assert len(read_jsonl(session_log)) == 1, "Untrusted SessionStart hook executed"
        assert len(read_jsonl(prompt_log)) == 2, "Untrusted UserPromptSubmit hook executed"
        with server.lock:
            untrusted_requests = list(server.requests)
            server.requests.clear()
        assert len(untrusted_requests) == 1, untrusted_requests
        assert "block-probe" in json.dumps(untrusted_requests[0]), untrusted_requests[0]
        assert "session-start-context-probe" not in json.dumps(untrusted_requests[0]), untrusted_requests[0]
        assert not server.unexpected, f"Unexpected HTTP requests: {server.unexpected}"

        client.close()
    except Exception:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)
        raise

    print(
        f"{EXPECTED_VERSION} stdio app-server verified SessionStart invocation/context "
        "and UserPromptSubmit allow/veto without live requests."
    )


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), LocalResponses) as server:
        server.lock = threading.Lock()
        server.requests = []
        server.unexpected = []
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp).resolve(), server)
            with Path(sys.argv[2]).open("a") as trace:
                for event in EVENTS:
                    print(json.dumps(dict(harness="codex", namespace="hooks", event=event)), file=trace)
        finally:
            server.shutdown()
