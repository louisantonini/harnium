"""Receive a native invalidation after editing a watched skill."""
MEMBERS = ["protocol.skills.changed"]

import threading
from daemon_fixture import isolated_daemon

with isolated_daemon() as daemon:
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
        assert daemon.cli("skills changed", "--timeout", "8")["event"] == "skills/changed"
    finally:
        stop.set()
        writer.join()
