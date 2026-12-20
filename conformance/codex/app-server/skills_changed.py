"""Receive a native invalidation after editing a watched skill."""
MEMBERS = ["protocol.skills.changed"]

import json
import threading
from codex_fixture import CodexFixture
from daemon_fixture import running_daemon

with CodexFixture() as fx:
    with (fx.codex_home / "config.toml").open("a") as config:
        config.write(f'\n[projects.{json.dumps(str(fx.project))}]\ntrust_level = "trusted"\n')
    (fx.codex_home / "skills").mkdir()
    with running_daemon(fx) as daemon:
        skill = daemon.fx.codex_home / "skills/probe/SKILL.md"
        skill.parent.mkdir(parents=True)
        skill.write_text("---\nname: probe\ndescription: Fixture skill\n---\nProbe\n")
        daemon.thread()
        listed = daemon.client.call("skills/list", {"cwds": [str(daemon.fx.project)], "forceReload": True})
        assert any(s["path"] == str(skill) for g in listed["data"] for s in g["skills"])
        stop = threading.Event()

        def edit():
            while not stop.wait(2):
                with skill.open("a") as out:
                    out.write("Update\n")

        writer = threading.Thread(target=edit)
        writer.start()
        try:
            res = daemon.cli("skills changed", "--timeout", "8")
            assert res["event"] == "skills/changed", res
            assert isinstance(res["emitted_at_ms"], int) and res["emitted_at_ms"] > 0, res
            assert res["notification"]["method"] == "skills/changed", res
            assert res["notification"]["emittedAtMs"] == res["emitted_at_ms"], res
            assert res["notification"].get("params") == res["params"], res
        finally:
            stop.set()
            writer.join()
