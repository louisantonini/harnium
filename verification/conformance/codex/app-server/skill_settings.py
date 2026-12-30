"""Verify discovery independently through the same server after each mutation."""
MEMBERS = ["protocol.skills.config.write", "protocol.skills.extra_roots.set"]

from contextlib import closing
from verification.fixtures.codex.daemon_fixture import LocalDaemonWs, isolated_daemon

with isolated_daemon() as daemon:
    root = daemon.fx.root / "extra"
    skill = root / "extra-probe" / "SKILL.md"
    skill.parent.mkdir(parents=True)
    skill.write_text("---\nname: extra-probe\ndescription: Extra root probe\n---\nFixture\n")

    def discovery(client=daemon.client):
        listed = client.call("skills/list", {"cwds": [str(daemon.fx.project)], "forceReload": True})
        return [s["enabled"] for group in listed["data"] for s in group["skills"] if s["path"] == str(skill)]

    assert discovery() == []
    daemon.cli("skills extra-roots set", "--root", root)
    assert discovery() == [True]
    # The setter has exited. A new connection on the same daemon still sees the root.
    with closing(LocalDaemonWs(daemon.socket)) as peer:
        assert discovery(peer) == [True]
    sibling = daemon.turn(daemon.thread(), "list available skills")
    assert "extra-probe" in sibling
    for selector, value in (("--name", "extra-probe"), ("--path", skill)):
        for flag, enabled in (("--disable", False), ("--enable", True)):
            result = daemon.cli("skills config write", selector, value, flag)
            assert result["effective_enabled"] is enabled
            assert discovery() == [enabled]
    daemon.cli("skills extra-roots set", "--clear")
    assert discovery() == []
    assert "extra-probe" not in daemon.turn(daemon.thread(), "after clear")
