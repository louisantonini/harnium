"""Publish a change while a model request is in flight."""
MEMBERS = ["protocol.turn.settings.update"]

from verification.fixtures.codex.live_turn_fixture import published_turn

with published_turn() as (daemon, tid, publish):
    assert publish() == "targetUnavailable"
    daemon.turn(tid, "second")
