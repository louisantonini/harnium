"""Verify a native peer message against the receiving session's recorded origin."""

MEMBERS = ["session.message.origin"]

from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time

from verification.fixtures.claude.fixture import Messages, harnctl, requests
from verification.fixtures.claude.session_fixture import start_pty, stop_pty, drain


class SessionMessages(Messages):
    peer = None

    def tool_request(self, body):
        messages = json.dumps(body["messages"])
        if "sender-fixture" in messages and "tool_result" not in messages:
            return "SendMessage", dict(to=self.peer, message="peer-delivery-probe", summary="peer test")


with tempfile.TemporaryDirectory(dir="/tmp") as work, ThreadingHTTPServer(("127.0.0.1", 0), SessionMessages) as server:
    home = Path(work).resolve()
    config = home / ".claude"
    config.mkdir(mode=0o700)
    env = dict(PATH=os.environ["PATH"], HOME=str(home), TMPDIR=str(home), CLAUDE_CONFIG_DIR=str(config),
               ANTHROPIC_AUTH_TOKEN="local-test", ANTHROPIC_BASE_URL=f"http://127.0.0.1:{server.server_port}",
               DISABLE_AUTOUPDATER="1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1", TERM="xterm-256color")
    (config / ".claude.json").write_text(json.dumps(dict(
        hasCompletedOnboarding=True, theme="dark", lastOnboardingVersion=os.environ["HARNCTL_TARGET_REVISION"],
        projects={str(home): dict(hasTrustDialogAccepted=True)},
    )))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    plain_proc, plain_master = start_pty(["claude", "--permission-mode", "plan", "discovery-seed"], home, env)
    try:
        deadline = time.monotonic() + 12
        while time.monotonic() < deadline:
            drain(plain_master, .1)
            assert plain_proc.poll() is None
            registry = config / "sessions" / f"{plain_proc.pid}.json"
            if requests and registry.exists():
                record = json.loads(registry.read_text())
                sid = record["sessionId"]
                files = list((config / "projects").glob(f"*/{sid}.jsonl"))
                if files and any(row["type"] == "assistant" for row in map(json.loads, files[0].read_text().splitlines())):
                    transcript, = files
                    break
        else:
            raise AssertionError("missing receiver transcript")
        SessionMessages.peer = record["name"]
        assert SessionMessages.peer
        with subprocess.Popen(["claude", "-p", "--allowedTools", "SendMessage", "--", "sender-fixture"],
                              cwd=home, env=env, stdin=subprocess.DEVNULL,
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as sender:
            try:
                deadline = time.monotonic() + 16
                while time.monotonic() < deadline:
                    drain(plain_master, .1)
                    if sender.poll() is not None and any(
                        "discovery-seed" in str(r["messages"]) and "peer-delivery-probe" in str(r["messages"])
                        for r in requests
                    ):
                        break
                else:
                    raise AssertionError("peer message did not reach the original session's model request")
                assert sender.returncode == 0 and plain_proc.poll() is None
            finally:
                sender.kill()

        # A sender receipt alone cannot establish delivery. Check the recipient's persisted origin too.
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            drain(plain_master, .1)
            if any((row.get("origin") or {}).get("kind") == "peer" and "peer-delivery-probe" in str(row)
                   for row in map(json.loads, transcript.read_text().splitlines())):
                break
        else:
            raise AssertionError("missing peer origin in the receiving transcript")

        observed = subprocess.run([*harnctl, "transcript", "message", "origin", "--file", transcript],
                                  cwd=home, env=env, capture_output=True, check=True, text=True, timeout=10)
        assert "peer-delivery-probe" not in observed.stdout
        entries = json.loads(observed.stdout)["result"]["entries"]
        native = [row for row in map(json.loads, transcript.read_text().splitlines())
                  if (row.get("origin") or {}).get("kind") == "peer"]
        assert native and [
            dict(
                uuid=row["uuid"],
                parent_uuid=row["parent_uuid"],
                origin_kind=row["origin_kind"],
                origin=row["origin"],
                body_omitted=row["body_omitted"],
            )
            for row in entries
            if row["origin_kind"] == "peer"
        ] == [
            dict(
                uuid=row["uuid"],
                parent_uuid=row.get("parentUuid"),
                origin_kind="peer",
                origin={k: v for k, v in row["origin"].items() if k != "body"},
                body_omitted=("body" in row["origin"]),
            )
            for row in native
        ]
    finally:
        stop_pty(plain_proc, plain_master)
        server.shutdown()
