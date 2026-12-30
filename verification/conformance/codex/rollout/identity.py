"""Match a native rollout header to the thread announced by Codex."""
MEMBERS = ["session.rollout.identity"]

import json
from pathlib import Path
import sys
from verification.fixtures.codex.codex_fixture import CodexFixture

cli = [Path(sys.argv[1]).resolve(), "codex", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]
with CodexFixture() as fx:
    turn = fx.exec("rollout-identity-fixture", json_output=True, ephemeral=False)
    assert turn.returncode == 0, turn.stderr
    events = [json.loads(line) for line in turn.stdout.splitlines()]
    tid, = [e["thread_id"] for e in events if e["type"] == "thread.started"]
    path, = (fx.codex_home / "sessions").rglob(f"rollout-*-{tid}.jsonl")
    result = fx.run_cmd([*cli, "rollout", "session", "identity", "--file", path])
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout)["result"] == {"thread_id": tid, "file": str(path)}
