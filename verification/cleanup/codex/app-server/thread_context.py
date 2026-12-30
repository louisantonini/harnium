"""Model history survives daemon replacement, isolated to the selected thread."""
MEMBERS = ["session.thread.inject_items", "session.thread.settings.update"]

import json
from verification.fixtures.codex.codex_fixture import CodexFixture
from verification.fixtures.codex.daemon_fixture import running_daemon

with CodexFixture() as fx:
    cfg = fx.codex_home / "config.toml"
    original = cfg.read_bytes()
    marker = "isolated-history-119"
    items = [{"type": "message", "role": "developer", "content": [{"type": "input_text", "text": marker}]}]
    for forced in (False, True):
        with running_daemon(fx, force_exit=forced) as daemon:
            tid = daemon.thread()
            peer = daemon.thread()
            daemon.turn(tid, "initial turn")
            daemon.cli("thread inject-items", "--thread", tid, "--items", json.dumps(items))
            daemon.cli("thread settings update", "--thread", tid, "--settings", '{"model":"fixture-b"}')
            assert marker in daemon.turn(tid, "next turn")
            assert fx.server.requests[0].body["model"] == "fixture-b"
            direct = daemon.thread()
            daemon.turn(direct, "seed turn")
            daemon.cli("thread inject-items", "--thread", direct, "--items", json.dumps(items))
            assert marker not in daemon.turn(peer, "sibling turn")
            assert fx.server.requests[0].body["model"] == fx.model
        with running_daemon(fx) as fresh:
            assert marker not in fresh.turn(fresh.thread(), "new thread")
            assert fx.server.requests[0].body["model"] == fx.model
            fresh.client.call("thread/resume", {"threadId": tid})
            assert marker in fresh.turn(tid, "resumed turn")
            fresh.client.call("thread/resume", {"threadId": direct})
            assert marker in fresh.turn(direct, "resume without intervening turn")
        assert cfg.read_bytes() == original
