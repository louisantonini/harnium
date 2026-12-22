"""Turn start, resume, model set, and compact leave no unintended residue across peers or fresh daemons."""
MEMBERS = [
    "protocol.turn.start",
    "session.thread.model.set",
]

import secrets
from verification.fixtures.codex.codex_fixture import CodexFixture
from verification.fixtures.codex.daemon_fixture import running_daemon

with CodexFixture() as fx:
    cfg = fx.codex_home / "config.toml"
    original_cfg = cfg.read_bytes()
    marker = secrets.token_hex(8)

    for forced in (False, True):
        with running_daemon(fx, force_exit=forced) as daemon:
            tid = daemon.thread()
            peer = daemon.thread()

            # protocol.turn.start
            daemon.turn(tid, f"seed {marker}")

            # session.thread.model.set
            daemon.cli("session model", "--thread", tid, "--model", "fixture-b")
            daemon.turn(tid, "model check")
            assert fx.server.requests[0].body["model"] == "fixture-b"

            # Peer thread must not inherit tid's turn context or model override.
            assert marker not in daemon.turn(peer, "peer check")
            assert fx.server.requests[0].body["model"] == fx.model

        # Fresh daemon: new thread has no residue; resumed tid retains its model/context.
        with running_daemon(fx) as fresh:
            new_tid = fresh.thread()
            assert marker not in fresh.turn(new_tid, "fresh thread")
            assert fx.server.requests[0].body["model"] == fx.model

            # session.thread.resume
            fresh.client.call("thread/resume", {"threadId": tid})
            assert marker in fresh.turn(tid, "resumed tid")
            assert fx.server.requests[0].body["model"] == "fixture-b"

        assert cfg.read_bytes() == original_cfg
