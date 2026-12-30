"""Query settings and reloaded skills stay local after EOF and controller termination."""
MEMBERS = ["skills.reload", "settings.apply"]
REQUIRES = ["sdk"]

import json
import os
import secrets
import signal
import subprocess
import sys
import time

from verification.fixtures.claude.query_fixture import clients


def exited(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return True
    return False


with clients(sys.argv[3]) as (project, launch, _):
    skill = project / ".claude/skills/sample/SKILL.md"
    skill.parent.mkdir(parents=True)
    seen = []
    with launch() as sibling:
        sibling.turn("baseline")
        for sig in (None, signal.SIGTERM, signal.SIGKILL):
            marker, description = secrets.token_hex(8), secrets.token_hex(8)
            seen.extend((marker, description))
            settings = {"hooks": {"UserPromptSubmit": [{"hooks": [{"type": "command", "command": f"echo {marker}"}]}]}}
            with launch("--apply-flag-settings", json.dumps(settings), "--reload-skills",
                        expected_exit=-(sig or 0)) as target:
                target.wait("control_response", "initial-settings")
                target.wait("control_response", "initial-skills")
                child, = subprocess.check_output(["pgrep", "-P", str(target.proc.pid)], text=True).split()
                skill.write_text(f"---\nname: sample\ndescription: {description}\n---\nBody\n")
                target.send(dict(type="control_request", request_id="reload", request=dict(subtype="reload_skills")))
                assert description in json.dumps(target.wait("control_response", "reload"))
                body = target.turn("deliver")
                assert body.count(marker) == 1 and description in body
                if sig:
                    target.proc.send_signal(sig)
            deadline = time.monotonic() + 8
            while not exited(int(child)) and time.monotonic() < deadline:
                time.sleep(0.05)
            assert exited(int(child)), (sig, child)
            skill.unlink()
            for base in (project, project.parent):
                assert not list((base / ".claude").glob("settings*.json"))
            body = sibling.turn("sibling")
            assert marker not in body
            assert description not in body
    with launch() as fresh:
        body = fresh.turn("fresh")
        assert all(value not in body for value in seen)
