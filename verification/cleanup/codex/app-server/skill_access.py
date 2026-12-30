"""Remote reads leave local skill material and configuration unchanged."""
MEMBERS = ["protocol.plugin.skill.read"]

from verification.fixtures.codex.catalog_fixture import local_catalog
from verification.fixtures.codex.codex_fixture import CodexFixture
from verification.fixtures.codex.daemon_fixture import running_daemon

with CodexFixture() as fx:
    local_catalog(fx)
    skill = fx.codex_home / "skills/probe/SKILL.md"
    skill.parent.mkdir(parents=True)
    skill.write_text("---\nname: probe\ndescription: Fixture skill\n---\nProbe\n")
    files = [skill, fx.codex_home / "auth.json", fx.codex_home / "config.toml"]
    snapshot = [path.read_bytes() for path in files]
    with running_daemon(fx) as daemon:
        daemon.cli("plugin skill read", "--marketplace", "openai-curated-remote",
                   "--plugin", "example", "--skill", "probe")
    assert snapshot == [path.read_bytes() for path in files]
    assert list(skill.parent.iterdir()) == [skill]
