"""Verify continuation, explicit settings and fork identity in both print formats."""
MEMBERS = [
    "cli.print.resume", "cli.print.model", "cli.print.effort", "cli.print.permission-mode", "cli.print.fork-session",
    "cli.print.stream.resume", "cli.print.stream.model", "cli.print.stream.effort", "cli.print.stream.permission-mode",
    "cli.print.stream.fork-session",
]

from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
from verification.fixtures.claude.fixture import Messages, harnctl, requests

with tempfile.TemporaryDirectory() as work, ThreadingHTTPServer(("127.0.0.1", 0), Messages) as server:
    home = Path(work).resolve()
    config = home / ".claude"
    config.mkdir()
    env = dict(PATH=os.environ["PATH"], HOME=str(home), TMPDIR=str(home), CLAUDE_CONFIG_DIR=str(config),
               ANTHROPIC_AUTH_TOKEN="local-test", ANTHROPIC_BASE_URL=f"http://127.0.0.1:{server.server_port}",
               DISABLE_AUTOUPDATER="1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1")

    def run(*cmd):
        return subprocess.run(cmd, env=env, cwd=home, capture_output=True, check=True, timeout=30,
                              stdin=subprocess.DEVNULL, text=True).stdout

    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        for stream in (False, True):
            seed = json.loads(run("claude", "-p", "--output-format", "json", "independent-seed"))
            sid = seed["session_id"]
            command = [*harnctl, "cli", "print", *(["stream"] if stream else [])]
            model = "claude-sonnet-4-6"
            for fork in (False, True):
                requests.clear()
                prompt = "fork-probe" if fork else "resume-probe"
                out = run(*command, "--resume", sid, "--model", model, "--effort", "low", "--permission-mode", "plan",
                          *(["--fork-session"] if fork else []), prompt)
                if stream:
                    events = [json.loads(line)["result"] for line in out.splitlines()]
                    result = next(row["event"] for row in events if row["type"] == "result")
                else:
                    result = json.loads(out)["result"]
                assert result["session_id"] and (result["session_id"] != sid) == fork
                request = next(req for req in requests if prompt in str(req["messages"]))
                assert "independent-seed" in str(request["messages"])
                assert request["model"] == model and request["output_config"]["effort"] == "low"
                file, = (config / "projects").glob(f"*/{result['session_id']}.jsonl")
                rows = [json.loads(line) for line in file.read_text().splitlines()]
                assert any(row.get("permissionMode") == "plan" for row in rows)
    finally:
        server.shutdown()
