"""Distinguish advertisement from delivery of the skill body on a loaded thread."""
MEMBERS = ["protocol.turn.start.skill"]

import secrets
from verification.fixtures.codex.daemon_fixture import isolated_daemon

with isolated_daemon() as daemon:
    marker = secrets.token_hex(12)
    path = daemon.fx.project / ".agents/skills/fixture-probe/SKILL.md"
    path.parent.mkdir(parents=True)
    path.write_text(f"---\nname: fixture-probe\ndescription: Delivery probe\n---\n{marker}\n")
    thread = daemon.thread()
    control = daemon.turn(thread, "initial turn")
    assert "fixture-probe" in control and marker not in control
    assert marker in daemon.turn(thread, "next turn", "--skill", "fixture-probe", path)
    replacement = secrets.token_hex(12)
    path.write_text(path.read_text().replace(marker, replacement))
    history = daemon.turn(thread, "ordinary follow-up")
    assert history.count(marker) == 1 and replacement not in history
    updated = daemon.turn(thread, "explicit refresh", "--skill", "fixture-probe", path)
    assert updated.count(marker) == 1 and updated.count(replacement) == 1
    sibling = daemon.turn(daemon.thread(), "independent thread")
    assert "fixture-probe" in sibling and marker not in sibling and replacement not in sibling
