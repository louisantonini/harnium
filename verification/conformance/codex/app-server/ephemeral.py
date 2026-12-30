"""Ephemeral turn IDs support steering, while history-dependent controls must fail before dispatch."""
MEMBERS = ["session.thread.start", "protocol.turn.start", "protocol.turn.steer"]

from pathlib import Path
import sys
import threading
import time

from verification.fixtures.codex.codex_fixture import CodexFixture, text_response
from verification.fixtures.codex.daemon_fixture import running_daemon

ready = threading.Event()
release = threading.Event()


def respond(request):
    if not ready.is_set():
        ready.set()
        assert release.wait(25)
        return text_response("first")
    return text_response("second", response_id="resp_second", item_id="msg_second")


with CodexFixture(responder=respond) as fx, running_daemon(fx) as daemon:
    tid = daemon.cli("session start", "--project", fx.project)["thread_id"]
    target = ["--thread", tid]
    turn = daemon.cli("turn start", *target, "initial")["turn_id"]
    try:
        assert ready.wait(10)
        state = daemon.cli("turn status", *target)
        assert state["active"] and state["ephemeral"] and state["active_turn"] is None
        for command in [
            ["turn", "events", "--timeout-ms", "100"],
            ["turn", "events", "stream", "--turn", turn, "--timeout-ms", "100"],
            ["subagents", "activity", "--timeout-ms", "100"],
            ["session", "token-usage", "--timeout-ms", "100"],
            ["thread", "settings"],
            ["turn", "interrupt", "--turn", turn],
        ]:
            result = fx.run_cmd([Path(sys.argv[1]).resolve(), "codex", "app-server", *command,
                                 "--socket", daemon.socket, *target])
            assert result.returncode and not result.stdout and "requires a persisted thread" in result.stderr, result
        # The refused interrupt must leave the exact turn steerable.
        steer = daemon.cli("turn steer", *target, "--turn", turn, "ephemeral-follow-up")
        assert steer["turn_id"] == turn
    finally:
        release.set()
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline and len(fx.server.requests) < 2:
        time.sleep(.05)
    assert any("ephemeral-follow-up" in text for req in fx.server.requests[1:] for text in req.input_texts(role="user"))
