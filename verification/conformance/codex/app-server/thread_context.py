"""Inspect model input on subsequent turns through the local Responses fixture."""
MEMBERS = ["session.thread.inject_items", "session.thread.settings.update"]

import json
from verification.fixtures.codex.daemon_fixture import isolated_daemon

with isolated_daemon() as daemon:
    tid = daemon.thread()
    daemon.turn(tid, "initial turn")
    items = [{"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "unique-marker-513"}]}]
    daemon.cli("thread inject-items", "--thread", tid, "--items", json.dumps(items))
    daemon.cli("thread settings update", "--thread", tid, "--settings", '{"model":"fixture-model-b"}')
    assert len(daemon.fx.server.requests) == 1
    assert "unique-marker-513" in daemon.turn(tid, "next turn")
    assert daemon.fx.server.requests[0].body["model"] == "fixture-model-b"
