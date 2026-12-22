"""Read a native print transcript without exposing prompt or response bodies."""
MEMBERS = ["session.message.lineage", "session.turn.settings"]

from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
from verification.fixtures.claude.fixture import Messages, harnctl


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
        seed = json.loads(run("claude", "-p", "--output-format", "json", "--effort", "low",
                              "--append-system-prompt", "private-directive", "private-prompt"))
    finally:
        server.shutdown()
    file, = (config / "projects").glob(f"*/{seed['session_id']}.jsonl")
    records = [json.loads(line) for line in file.read_text().splitlines()]

    def read(*path):
        raw = run(*harnctl, "transcript", *path, "--file", file)
        assert all(value not in raw for value in ("private-directive", "private-prompt", "local-ok", str(home)))
        return json.loads(raw)["result"]

    messages = read("message", "lineage")["messages"]
    assert messages and messages == [{"uuid": r["uuid"], "parent_uuid": r.get("parentUuid")} for r in records if r.get("uuid")]
    settings = read("turn", "settings")["entries"]
    assistant = next(r for r in records if r["type"] == "assistant")
    assert any(r["model"] == assistant["message"]["model"] and r["uuid"] == assistant["uuid"]
               and r["effort"] == assistant["effort"] == "low" for r in settings)
    assert any(r["kind"] == "attachment" and r["system_prompt_present"] for r in settings)
    origins = read("message", "origin")["entries"]
    assert [r["origin_kind"] for r in origins] == [r["origin"]["kind"] for r in records if r.get("origin", {}).get("kind")]
