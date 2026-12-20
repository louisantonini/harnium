"""Read a remote plugin skill against a local ChatGPT catalog."""
MEMBERS = ["protocol.plugin.skill.read"]

from catalog_fixture import local_catalog
from codex_fixture import CodexFixture
from daemon_fixture import running_daemon

with CodexFixture() as fx:
    local_catalog(fx)
    with running_daemon(fx) as daemon:
        result = daemon.cli("plugin skill read", "--marketplace", "openai-curated-remote",
                            "--plugin", "example", "--skill", "probe")
        assert result["contents"] == "fixture contents", result
