"""Only the current idle registry owner can receive the exit request."""
MEMBERS = ["instance.terminate"]

from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
from verification.fixtures.claude.fixture import Messages, harnctl
from verification.fixtures.exit_fixture import check_exit

with tempfile.TemporaryDirectory() as work, ThreadingHTTPServer(("127.0.0.1", 0), Messages) as server:
    home = Path(work).resolve()
    config = home / ".claude"
    config.mkdir()
    (config / ".claude.json").write_text(json.dumps(dict(
        hasCompletedOnboarding=True, theme="dark", lastOnboardingVersion=os.environ["HARNCTL_TARGET_REVISION"],
        projects={str(home): dict(hasTrustDialogAccepted=True)})))
    env = dict(PATH=os.environ["PATH"], HOME=str(home), TMPDIR=str(home), CLAUDE_CONFIG_DIR=str(config),
               ANTHROPIC_AUTH_TOKEN="local-test", ANTHROPIC_BASE_URL=f"http://127.0.0.1:{server.server_port}",
               DISABLE_AUTOUPDATER="1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1", TERM="xterm-256color")
    threading.Thread(target=server.serve_forever, daemon=True).start()
    seed = subprocess.check_output(["claude", "-p", "--output-format", "json", "seed"], cwd=home, env=env, timeout=30)
    sid = json.loads(seed)["session_id"]

    def identify(pid):
        raw = subprocess.check_output([*harnctl, "registry", "session", "discover"], cwd=home, env=env, timeout=10)
        for row in json.loads(raw)["result"]["sessions"]:
            if row["pid"] == pid and row["session_id"] == sid and row["status"] == "idle":
                return ["--started-at", str(row["started_at"])]

    check_exit(harnctl, home, env, sid, identify)
    server.shutdown()
