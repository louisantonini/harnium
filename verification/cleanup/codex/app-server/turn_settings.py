"""A turn-only reviewer update must never change subsequent thread settings."""
MEMBERS = ["protocol.turn.settings.update"]

from verification.fixtures.codex.live_turn_fixture import published_turn

with published_turn() as (daemon, tid, publish):
    assert daemon.client.call("thread/resume", {"threadId": tid})["approvalsReviewer"] == "user"
    peer = daemon.client.call("thread/start", {"cwd": str(daemon.fx.project)})
    assert peer["approvalsReviewer"] == "user"
