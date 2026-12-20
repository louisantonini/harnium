"""Continue a native exec thread by explicit UUID after its original writer exits."""
MEMBERS = ["exec.control.resume"]

import json
from pathlib import Path
import sys
from codex_fixture import CodexFixture

cli = [Path(sys.argv[1]).resolve(), "codex", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]
with CodexFixture() as fx:
    first = fx.exec("independent-seed", ephemeral=False, json_output=True)
    assert first.returncode == 0, first.stderr
    tid, = [e["thread_id"] for e in map(json.loads, first.stdout.splitlines()) if e["type"] == "thread.started"]
    args = [*cli, "cli", "exec", "--strict-config", "--skip-git-repo-check", "--sandbox", "read-only", "--resume", tid]
    fx.server.clear_requests()
    fx.server.queue_text("resumed-response")
    turn = fx.run_cmd([*args, "--", "-resume-probe"])
    assert turn.returncode == 0, turn.stderr
    body = json.loads(turn.stdout)["result"]
    assert body["thread_id"] == tid and body["text"] == "resumed-response"
    inputs = fx.server.requests[-1].input_texts(role="user")
    assert any("independent-seed" in text for text in inputs)
    assert any("-resume-probe" in text for text in inputs)
    assert not fx.server.unexpected_requests

    # An unknown UUID must never silently start a fresh turn.
    fx.server.clear_requests()
    missing = [*args[:-1], "00000000-0000-4000-8000-000000000001", "--", "never submit"]
    rejected = fx.run_cmd(missing)
    assert rejected.returncode != 0 and not fx.server.requests
