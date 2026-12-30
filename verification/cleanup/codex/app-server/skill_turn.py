"""Skill turn delivery stays scoped to the intended thread and does not persist extra roots or alter disk."""
MEMBERS = ["protocol.turn.start.skill"]

import secrets
from verification.fixtures.codex.codex_fixture import CodexFixture
from verification.fixtures.codex.daemon_fixture import running_daemon

with CodexFixture() as fx:
    marker = secrets.token_hex(12)
    path = fx.project / ".agents/skills/fixture-probe/SKILL.md"
    path.parent.mkdir(parents=True)
    content = f"---\nname: fixture-probe\ndescription: Cleanup probe\n---\n{marker}\n"
    path.write_text(content)

    with running_daemon(fx, force_exit=True) as daemon:
        roots_before = daemon.client.call("skills/list", {"cwds": [str(fx.project)], "forceReload": True})
        thread = daemon.thread()
        assert marker in daemon.turn(thread, "use skill", "--skill", "fixture-probe", path)
        assert marker in daemon.turn(thread, "follow-up")
        assert marker not in daemon.turn(daemon.thread(), "sibling")

    with running_daemon(fx) as fresh:
        assert marker not in fresh.turn(fresh.thread(), "fresh")
        assert path.read_text() == content
        roots_after = fresh.client.call("skills/list", {"cwds": [str(fx.project)], "forceReload": True})
        assert roots_after == roots_before
