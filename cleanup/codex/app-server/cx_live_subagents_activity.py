"""Observing subagent activity leaves no residue across peers or daemon restarts."""
MEMBERS = ["subagents.protocol.observe-activity"]

from codex_fixture import CodexFixture
from daemon_fixture import running_daemon

with CodexFixture() as fx:
    cfg = fx.codex_home / "config.toml"
    original = cfg.read_bytes()
    for forced in (False, True):
        with running_daemon(fx, force_exit=forced) as daemon:
            tid = daemon.thread()
            peer = daemon.thread()
            assert "subagent-probe" in daemon.turn(tid, "subagent-probe")
            activity = daemon.cli("subagents activity", "--thread", tid, "--timeout-ms", "200")
            assert isinstance(activity, dict)
            assert "peer-turn" in daemon.turn(peer, "peer-turn")

        with running_daemon(fx) as fresh:
            assert "fresh-turn" in fresh.turn(fresh.thread(), "fresh-turn")
            assert cfg.read_bytes() == original
