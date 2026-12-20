"""A watcher disconnects after one event, leaving another connection usable."""
MEMBERS = ["protocol.skills.changed"]

import json
from pathlib import Path
import subprocess
import sys
import time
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
        daemon.client.call("skills/list", {"cwds": [str(daemon.fx.project)], "forceReload": True})
        cmd = [Path(sys.argv[1]).resolve(), "codex", f"--trace={Path(sys.argv[2]).resolve()}",
               "app-server", "skills", "changed", "--socket", daemon.socket, "--timeout", "8"]
        with subprocess.Popen(cmd, cwd=daemon.fx.project, env=daemon.fx.env) as watcher:
            time.sleep(.5)
            assert watcher.poll() is None
            watcher.kill()
            watcher.wait(timeout=5)
        with subprocess.Popen(cmd, cwd=daemon.fx.project, env=daemon.fx.env, stdout=subprocess.DEVNULL) as watcher:
            time.sleep(2)
            skill.write_text(skill.read_text() + "Update\n")
            assert watcher.wait(timeout=10) == 0
        assert daemon.client.call("skills/list", {"cwds": [str(daemon.fx.project)]})["data"]
