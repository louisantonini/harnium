"""Read a loopback Claude conversation via the pinned SDK."""
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
from verification.fixtures.claude.fixture import Messages, harnctl

MEMBERS = ["session.index", "session.text"]
REQUIRES = ["sdk"]

with tempfile.TemporaryDirectory() as work, ThreadingHTTPServer(("127.0.0.1", 0), Messages) as server:
    home = Path(work).resolve()
    env = dict(PATH=os.environ["PATH"], HOME=str(home), TMPDIR=str(home),
               CLAUDE_CONFIG_DIR=str(home / ".claude"), ANTHROPIC_AUTH_TOKEN="local-test",
               ANTHROPIC_BASE_URL=f"http://127.0.0.1:{server.server_port}",
               DISABLE_AUTOUPDATER="1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1")
    def run(*cmd):
        return json.loads(subprocess.check_output(cmd, env=env, cwd=home, timeout=30, stdin=subprocess.DEVNULL))

    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        sid = run("claude", "-p", "--output-format", "json", "local-question")["session_id"]
    finally:
        server.shutdown()
    sdk = [*harnctl, "sdk", "session"]
    package = Path(sys.argv[3]).resolve()
    page = run(*sdk, "index", "--sdk", package, "--project", home, "--limit", "1")["result"]
    assert page["rows"][0]["id"] == sid and page["next"] == "1", page
    assert not run(*sdk, "index", "--sdk", package, "--all-projects", "--cursor", page["next"])["result"]["rows"]
    result = run(*sdk, "text", "--sdk", package, "--project", home, "--session", sid)["result"]
    assert result["messages"] == [{"user": True, "text": "local-question"}, {"user": False, "text": "local-ok"}], result
