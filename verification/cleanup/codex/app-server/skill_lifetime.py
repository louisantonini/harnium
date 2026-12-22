"""Daemon-local roots survive client exit but expire on daemon restart with the same home."""
MEMBERS = ["protocol.skills.extra_roots.set"]

from verification.fixtures.codex.codex_fixture import CodexFixture
from verification.fixtures.codex.daemon_fixture import running_daemon

with CodexFixture() as fx:
    root = fx.root / "temporary"
    skill = root / "probe" / "SKILL.md"
    skill.parent.mkdir(parents=True)
    skill.write_text("---\nname: probe\ndescription: Check lifetime\n---\nProbe\n")

    def visible(daemon):
        result = daemon.client.call("skills/list", {"cwds": [str(fx.project)], "forceReload": True})
        return any(s["path"] == str(skill) for group in result["data"] for s in group["skills"])

    for forced in (False, True):
        with running_daemon(fx, force_exit=forced) as daemon:
            assert not visible(daemon)
            daemon.cli("skills extra-roots set", "--root", root)
            assert visible(daemon)
    with running_daemon(fx) as fresh:
        assert not visible(fresh)
