"""SDK session and subagent inspection bindings leave the disposable fixture untouched."""
MEMBERS = ["session.info", "session.messages", "session.subagent-messages", "session.subagents", "sessions.list"]
REQUIRES = ["sdk"]

from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading

from verification.fixtures.filesystem_fixture import reader, snapshot
from verification.fixtures.claude.fixture import Messages, harnctl


class SubagentMessages(Messages):
    def tool_request(self, body):
        conversation = json.dumps(body.get("messages", []))
        if "sdk-subagent-probe" in conversation and "tool_result" not in conversation:
            return "Agent", dict(
                description="probe worker",
                prompt="subagent-turn-jasmine",
                subagent_type="general-purpose",
            )
        return None


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp).resolve()
    (root / ".claude").mkdir()
    project = root / "project"
    project.mkdir()

    server = ThreadingHTTPServer(("127.0.0.1", 0), SubagentMessages)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        env = dict(
            PATH=os.environ["PATH"],
            HOME=str(root),
            TMPDIR=str(root),
            CLAUDE_CONFIG_DIR=str(root / ".claude"),
            ANTHROPIC_AUTH_TOKEN="local-test",
            ANTHROPIC_BASE_URL=f"http://127.0.0.1:{server.server_port}",
            DISABLE_AUTOUPDATER="1",
            CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
            GIT_CONFIG_NOSYSTEM="1",
            GIT_CONFIG_GLOBAL="/dev/null",
        )
        p = subprocess.run(
            ["claude", "-p", "--output-format", "json", "sdk-subagent-probe"],
            stdin=subprocess.DEVNULL,
            env=env,
            cwd=project,
            timeout=20,
            text=True,
            capture_output=True,
        )
        assert p.returncode == 0, p.stderr
        sid = json.loads(p.stdout)["session_id"]
    finally:
        server.shutdown()
        server.server_close()

    invoke = reader("claude", root, project)
    args = ("--project", str(project), "--sdk", sys.argv[3])
    rows = invoke("sdk", "listSessions", *args)
    assert any(r["sessionId"] == sid for r in rows), rows
    info = invoke("sdk", "getSessionInfo", sid, *args)
    assert info["sessionId"] == sid
    msgs = invoke("sdk", "getSessionMessages", sid, *args)
    assert msgs
    agent_id, = invoke("sdk", "listSubagents", sid, *args)
    sub_msgs = invoke("sdk", "getSubagentMessages", sid, agent_id, *args)
    assert sub_msgs

    # Failing calls must also leave the fixture untouched.
    before = snapshot(root)
    invoke("sdk", "getSessionInfo", "missing-session-id", *args, fail=True)
    invoke("sdk", "getSessionMessages", "missing-session-id", *args, fail=True)
    invoke("sdk", "listSubagents", "missing-session-id", *args, fail=True)
    invoke("sdk", "getSubagentMessages", sid, "missing-agent-id", *args, fail=True)
    assert snapshot(root) == before
