"""Verify native SessionStart continuation on resume and fork with exact session identity and model input delivery."""

EVENTS = ['hook.SessionStart']

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.dont_write_bytecode = True
from verification.fixtures.claude.fixture import hook_observer, harnctl

requests = []


class CountingMessages(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        requests.append(body)
        reply = f"local-reply-{len(requests)}"
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        def event(kind, **fields):
            data = json.dumps(dict(type=kind, **fields))
            self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())

        event("message_start", message=dict(
            id=f"msg_{len(requests)}", type="message", role="assistant",
            model=body["model"], content=[], usage=dict(input_tokens=8, output_tokens=0)))
        event("content_block_start", index=0, content_block=dict(type="text", text=""))
        event("content_block_delta", index=0, delta=dict(type="text_delta", text=reply))
        event("content_block_stop", index=0)
        event("message_delta", delta=dict(stop_reason="end_turn", stop_sequence=None),
              usage=dict(output_tokens=1))
        event("message_stop")


def check_rejected_inputs(home, env):
    non_exec = home / "non-exec-session-start"
    non_exec.write_text("#!/usr/bin/env python3\n")
    non_exec.chmod(0o600)
    requests.clear()
    bad_exec = subprocess.run(
        [*harnctl, "cli", "launch", "--on", "SessionStart", non_exec,
         "--", "-p", "--", "session-start-rejected"],
        env=env, cwd=home, timeout=20, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert bad_exec.returncode != 0 and not requests, (bad_exec.returncode, bad_exec.stderr, requests)

    exec_hook = home / "exec-session-start"
    exec_hook.write_text("#!/usr/bin/env python3\n")
    exec_hook.chmod(0o700)
    native_conflict = subprocess.run(
        [*harnctl, "cli", "launch", "--on", "SessionStart", exec_hook,
         "--", "--settings={}", "-p", "--", "session-start-rejected"],
        env=env, cwd=home, timeout=20, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert native_conflict.returncode != 0 and not requests, (
        native_conflict.returncode, native_conflict.stderr, requests)

    settings_file = home / "extra-settings.json"
    settings_file.write_text("{}")
    flag_conflict = subprocess.run(
        [*harnctl, "cli", "launch", "--settings", settings_file, "--on", "SessionStart", exec_hook,
         "--", "-p", "--", "session-start-rejected"],
        env=env, cwd=home, timeout=20, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert flag_conflict.returncode != 0 and not requests, (
        flag_conflict.returncode, flag_conflict.stderr, requests)

    bad_event = subprocess.run(
        [*harnctl, "cli", "launch", "--on", "Session-Start", exec_hook,
         "--", "-p", "--", "session-start-rejected"],
        env=env, cwd=home, timeout=20, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert bad_event.returncode != 0 and not requests, (
        bad_event.returncode, bad_event.stderr, requests)
    print("SessionStart launch validation rejected non-executable handlers, invalid events and --settings conflicts.")


def check_continuation(home, env):
    hook = home / "session-start-resume"
    hook.write_text("""#!/usr/bin/env python3
import json, sys
from pathlib import Path
event = json.load(sys.stdin)
""" + hook_observer() + """
assert event["hook_event_name"] == "SessionStart"
assert Path(event["cwd"]).resolve() == Path.cwd()
with (Path.cwd() / "session-start-events.jsonl").open("a") as fh:
    fh.write(json.dumps(event) + "\\n")
source = event["source"]
sid = event["session_id"]
print(json.dumps({
    "hookSpecificOutput": {
        "hookEventName": "SessionStart",
        "additionalContext": f"session-start-marker-{source}-{sid}"
    }
}))
""")
    hook.chmod(0o700)
    log = home / "session-start-events.jsonl"
    if log.exists():
        log.unlink()

    def read_events():
        if not log.exists():
            return []
        return [json.loads(line) for line in log.read_text().splitlines() if line.strip()]

    # 1. Seed a persisted session via launch --on SessionStart.
    requests.clear()
    seed = subprocess.run(
        [*harnctl, "cli", "launch", "--on", "SessionStart", hook,
         "--", "-p", "--output-format", "json", "--", "seed-turn-cypress"],
        env=env, cwd=home, timeout=30, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert seed.returncode == 0, (seed.returncode, seed.stderr, seed.stdout)
    seed_out = json.loads(seed.stdout)
    sid = seed_out["session_id"]
    seed_reply = seed_out["result"]
    assert sid and seed_reply.startswith("local-reply-"), seed_out

    events = read_events()
    assert len(events) == 1, events
    ev_start = events[0]
    assert ev_start["source"] == "startup", ev_start
    assert ev_start["session_id"] == sid, (sid, ev_start)
    assert Path(ev_start["transcript_path"]).is_file(), ev_start
    assert any(
        f"session-start-marker-startup-{sid}" in json.dumps(r.get("messages", []))
        and "seed-turn-cypress" in json.dumps(r.get("messages", []))
        for r in requests
    ), requests

    # 2. Resume the persisted session and verify source='resume', identity continuity and context delivery.
    requests.clear()
    resumed = subprocess.run(
        [*harnctl, "cli", "launch", "--resume", sid, "--on", "SessionStart", hook,
         "--", "-p", "--output-format", "json", "--", "resumed-turn-cedar"],
        env=env, cwd=home, timeout=30, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert resumed.returncode == 0, (resumed.returncode, resumed.stderr, resumed.stdout)
    resumed_out = json.loads(resumed.stdout)
    assert resumed_out["session_id"] == sid, (sid, resumed_out)

    events = read_events()
    assert len(events) == 2, events
    ev_resume = events[1]
    assert ev_resume["source"] == "resume", ev_resume
    assert ev_resume["session_id"] == sid, (sid, ev_resume)
    assert ev_resume["transcript_path"] == ev_start["transcript_path"], (ev_start, ev_resume)
    assert isinstance(ev_resume.get("context_tokens"), int) and ev_resume["context_tokens"] > 0, ev_resume
    assert any(
        all(
            marker in json.dumps(r.get("messages", []))
            for marker in (
                "seed-turn-cypress",
                seed_reply,
                "resumed-turn-cedar",
                f"session-start-marker-resume-{sid}",
            )
        )
        for r in requests
    ), requests

    # 3. Fork the resumed session under an explicit UUID and verify source='fork' and branch isolation.
    explicit_fork_sid = "33333333-3333-4333-8333-333333333333"
    requests.clear()
    forked = subprocess.run(
        [*harnctl, "cli", "launch", "--fork-session", "--resume", sid,
         "--session-id", explicit_fork_sid, "--on", "SessionStart", hook,
         "--", "-p", "--output-format", "json", "--", "forked-turn-maple"],
        env=env, cwd=home, timeout=30, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert forked.returncode == 0, (forked.returncode, forked.stderr, forked.stdout)
    forked_out = json.loads(forked.stdout)
    assert forked_out["session_id"] == explicit_fork_sid, forked_out

    events = read_events()
    assert len(events) == 3, events
    ev_fork = events[2]
    assert ev_fork["source"] == "fork", ev_fork
    assert ev_fork["session_id"] == explicit_fork_sid, ev_fork
    assert ev_fork["transcript_path"] != ev_start["transcript_path"], (ev_start, ev_fork)
    assert Path(ev_fork["transcript_path"]).is_file(), ev_fork
    assert any(
        all(
            marker in json.dumps(r.get("messages", []))
            for marker in (
                "seed-turn-cypress",
                "resumed-turn-cedar",
                "forked-turn-maple",
                f"session-start-marker-fork-{explicit_fork_sid}",
            )
        )
        for r in requests
    ), requests

    # 4. Negative case: resuming a nonexistent session fails closed without firing SessionStart or model requests.
    missing_sid = "00000000-0000-4000-8000-000000000000"
    requests.clear()
    missing = subprocess.run(
        [*harnctl, "cli", "launch", "--resume", missing_sid, "--on", "SessionStart", hook,
         "--", "-p", "--output-format", "json", "--", "missing-resume-turn"],
        env=env, cwd=home, timeout=30, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert missing.returncode != 0 and missing_sid in missing.stderr, (
        missing.returncode, missing.stdout, missing.stderr)
    assert not requests, requests
    assert len(read_events()) == 3, read_events()

    print("SessionStart continuation verified: startup, resume, fork and missing-session fail-closed passed.")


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
    check_continuation(home, env)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), CountingMessages) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp).resolve(), server)
        finally:
            server.shutdown()
