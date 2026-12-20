"""Focused integration checks for native session resumption with a local Messages API."""

MEMBERS = ['cli.fork', 'cli.resume']

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.dont_write_bytecode = True
from fixture import binary, harnctl
requests = []


class Messages(BaseHTTPRequestHandler):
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

        event("message_start", message=dict(id=f"msg_{len(requests)}", type="message", role="assistant",
              model=body["model"], content=[], usage=dict(input_tokens=8, output_tokens=0)))
        event("content_block_start", index=0, content_block=dict(type="text", text=""))
        event("content_block_delta", index=0, delta=dict(type="text_delta", text=reply))
        event("content_block_stop", index=0)
        event("message_delta", delta=dict(stop_reason="end_turn", stop_sequence=None),
              usage=dict(output_tokens=1))
        event("message_stop")


def check(home, port):
    config = home / ".claude"
    config.mkdir()
    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        TMPDIR=str(home),
        CLAUDE_CONFIG_DIR=str(config),
        ANTHROPIC_AUTH_TOKEN="local-test",
        ANTHROPIC_BASE_URL=f"http://127.0.0.1:{port}",
        DISABLE_AUTOUPDATER="1",
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
    )

    def invoke(*args):
        return subprocess.run(
            args,
            cwd=home,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=25,
            text=True,
        )

    def cli(*args):
        p = invoke(*harnctl, *args)
        assert p.returncode == 0, (args, p.stderr, p.stdout[:300])
        return p.stdout

    caps = json.loads(cli("capabilities"))["result"]
    assert caps["version_match"], caps["installed_version"]
    assert caps["reference"]["cli.resume"]["implemented"] is True
    assert caps["reference"]["cli.resume"]["verified"] is True
    assert caps["reference"]["cli.resume"]["available"] is True
    assert caps["reference"]["cli.fork"]["implemented"] is True
    assert caps["reference"]["cli.fork"]["verified"] is True
    assert caps["reference"]["cli.fork"]["available"] is True

    # Create an initial persisted print session and capture its session_id.
    seed = invoke("claude", "-p", "--output-format", "json", "seed-turn-orchid")
    assert seed.returncode == 0, (seed.stderr, seed.stdout[:300])
    seed_payload = json.loads(seed.stdout)
    sid = seed_payload["session_id"]
    seed_reply = seed_payload["result"]
    assert sid and seed_reply.startswith("local-reply-"), seed_payload

    # Resume the session explicitly via harnctl and prove prior transcript continuity.
    requests.clear()
    hook=home/"context"
    hook.write_text("#!/bin/sh\necho context-probe\n")
    hook.chmod(0o700)
    resumed_raw = cli("cli", "launch", "--model", "claude-sonnet-4-6", "--effort", "high", "--on","UserPromptSubmit",str(hook),"--resume", sid, "--", "-p", "--output-format", "json", "resumed-turn-lavender")
    assert any(r.get("model")=="claude-sonnet-4-6" and r.get("output_config",{}).get("effort")=="high"
               and "context-probe" in json.dumps(r["messages"]) for r in requests if "messages" in r), list(map(dict.keys,requests))
    resumed = json.loads(resumed_raw)
    assert resumed["session_id"] == sid, (resumed["session_id"], sid)
    assert resumed["result"].startswith("local-reply-"), resumed
    assert any(
        all(
            marker in json.dumps(r["messages"])
            for marker in ("seed-turn-orchid", seed_reply, "resumed-turn-lavender")
        )
        for r in requests
        if "messages" in r
    ), [r.get("messages") for r in requests]

    # Negative cases: rejected inputs before exec and nonexistent session ID.
    for bad in (
        (),
        ("",),
        ("--continue",),
        ("--resume", sid),
        (sid, "-p", "missing-separator"),
        (sid, "--", "--continue", "-p", "conflict"),
        (sid, "--", "--fork-session", "-p", "conflict"),
        (sid, "--", "--session-id", "22222222-2222-4222-8222-222222222222", "-p", "conflict"),
    ):
        failed = invoke(*harnctl, "cli", "launch", "--resume", *bad)
        assert failed.returncode != 0 and not failed.stdout, (bad, failed.returncode, failed.stdout, failed.stderr)

    missing_sid = "00000000-0000-4000-8000-000000000000"
    missing = invoke(*harnctl, "cli", "launch", "--resume", missing_sid, "--", "-p", "--output-format", "json", "missing-probe")
    assert missing.returncode != 0, (missing.returncode, missing.stdout, missing.stderr)
    assert missing_sid in missing.stderr, missing.stderr

    print("cli.resume verified: transcript continuity and negative cases passed.")

    # Fork the resumed session under a newly generated session ID and verify transcript continuity.
    requests.clear()
    forked_raw = cli("cli", "launch", "--fork-session", "--resume", sid, "--", "-p", "--output-format", "json", "forked-turn-iris")
    forked = json.loads(forked_raw)
    fork_sid = forked["session_id"]
    assert fork_sid and fork_sid != sid, (fork_sid, sid)
    assert any(
        all(
            marker in json.dumps(r["messages"])
            for marker in ("seed-turn-orchid", "resumed-turn-lavender", "forked-turn-iris")
        )
        for r in requests
        if "messages" in r
    ), [r.get("messages") for r in requests]

    # Fork with an explicit target --session-id UUID.
    explicit_fork_sid = "22222222-2222-4222-8222-222222222222"
    requests.clear()
    explicit_fork = json.loads(
        cli("cli", "launch", "--fork-session", "--resume", sid, "--session-id", explicit_fork_sid, "--", "-p", "--output-format", "json", "explicit-fork-turn")
    )
    assert explicit_fork["session_id"] == explicit_fork_sid, explicit_fork
    assert any(
        all(
            marker in json.dumps(r["messages"])
            for marker in ("seed-turn-orchid", "resumed-turn-lavender", "explicit-fork-turn")
        )
        for r in requests
        if "messages" in r
    ), [r.get("messages") for r in requests]

    # Verify the original session remained isolated from the forked branch.
    requests.clear()
    orig_again = json.loads(cli("cli", "launch", "--resume", sid, "--", "-p", "--output-format", "json", "original-branch-check"))
    assert orig_again["session_id"] == sid, orig_again
    orig_msgs = json.dumps([r.get("messages") for r in requests if "messages" in r])
    assert "resumed-turn-lavender" in orig_msgs and "original-branch-check" in orig_msgs
    assert "forked-turn-iris" not in orig_msgs and "explicit-fork-turn" not in orig_msgs

    # Negative cases for cli.fork: rejected inputs, nonexistent source, invalid UUID.
    for bad in (
        (),
        ("",),
        ("--fork-session",),
        (sid, "-p", "missing-separator"),
        (sid, "--session-id", sid, "--", "-p", "same-id"),
        (sid, "--session-id", "--", "-p", "missing-uuid"),
        (sid, "--", "--fork-session", "-p", "duplicate-flag"),
        (sid, "--", "--session-id", explicit_fork_sid, "-p", "forwarded-session-id"),
    ):
        failed = invoke(*harnctl, "cli", "launch", "--fork-session", "--resume", *bad)
        assert failed.returncode != 0 and not failed.stdout, (bad, failed.returncode, failed.stdout, failed.stderr)

    missing_fork = invoke(*harnctl, "cli", "launch", "--fork-session", "--resume", missing_sid, "--", "-p", "--output-format", "json", "missing-fork")
    assert missing_fork.returncode != 0 and missing_sid in missing_fork.stderr, (missing_fork.returncode, missing_fork.stderr)

    bad_uuid = invoke(*harnctl, "cli", "launch", "--fork-session", "--resume", sid, "--session-id", "not-a-uuid", "--", "-p", "bad-uuid")
    assert bad_uuid.returncode != 0 and "UUID" in bad_uuid.stderr, (bad_uuid.returncode, bad_uuid.stderr)

    print("cli.fork verified: new session identity, branch isolation, and negative cases passed.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Messages) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp).resolve(), server.server_port)
        finally:
            server.shutdown()
