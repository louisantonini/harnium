"""Verify startup, inline skill contributions, fresh initialization and context on the same CLI."""
MEMBERS = ["session.startup", "plugins.reload", "session.reinitialize", "context"]
REQUIRES = ["sdk"]

import json
import secrets
import sys
from verification.fixtures.claude.query_fixture import clients


def inspect(usage):
    assert usage["maxTokens"] > 0 and usage["totalTokens"] >= 0
    assert usage["categories"] and all(row["name"] and isinstance(row["tokens"], int) for row in usage["categories"])


def control(client, subtype, **fields):
    client.send(dict(type="control_request", request_id=subtype, request=dict(subtype=subtype, **fields)))
    return client.wait("control_response", subtype)


with clients(sys.argv[3]) as (project, launch, _):
    plugin = project / "example"
    (plugin / ".claude-plugin").mkdir(parents=True)
    (plugin / ".claude-plugin/plugin.json").write_text('{"name":"example"}')
    skill = plugin / "skills/sample/SKILL.md"
    skill.parent.mkdir(parents=True)
    marker = secrets.token_hex(12)
    skill.write_text(f"---\ndescription: {marker}\n---\nBody\n")

    with launch("--startup", "--reload-plugins", "--reinitialize", "--context", "summary") as target:
        assert target.wait("control_response", "initial-startup") == {}
        assert marker not in json.dumps(target.wait("control_response", "initial-plugins")["commands"])
        before = target.wait("control_response", "initial-reinitialize")
        inspect(target.wait("control_response", "initial-context"))
        assert marker not in target.turn("before")
        added = control(target, "reload_plugins", options={"addPlugins": [{"type": "local", "path": str(plugin)}]})
        assert any(p["name"] == "example" for p in added["plugins"])
        assert marker in json.dumps(added["commands"])
        after = control(target, "reinitialize")
        assert after["pid"] == before["pid"]
        assert marker in json.dumps(after["commands"]) and marker not in json.dumps(before["commands"])
        assert marker in target.turn("after")
        inspect(control(target, "get_context_usage", detail="summary"))
