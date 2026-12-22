"""stream-json apply_flag_settings and reload_skills stay local after EOF, SIGTERM, and SIGKILL."""
MEMBERS = ["apply_flag_settings", "reload_skills"]

import json
import secrets
import signal
import subprocess

from verification.fixtures.claude.fixture import harnctl
from verification.fixtures.claude.query_fixture import clients


def send_control(client, env, project, key, value=None):
    subtype = "reload-skills" if value is None else "apply-flag-settings"
    cmd = [*harnctl, "stream-json", subtype, key]
    if value is not None:
        cmd.append(json.dumps(value))
    subprocess.run(cmd, stdout=client.proc.stdin, env=env, cwd=project, check=True, timeout=10)
    return client.wait("control_response", key)


with clients(None) as (project, launch, env):
    skill = project / ".claude/skills/sample/SKILL.md"
    skill.parent.mkdir(parents=True)
    seen = []
    with launch() as sibling:
        sibling.turn("baseline")
        for sig in (None, signal.SIGKILL):
            marker, description = secrets.token_hex(8), secrets.token_hex(8)
            seen.extend((marker, description))
            settings = {"hooks": {"UserPromptSubmit": [{"hooks": [{"type": "command", "command": f"echo {marker}"}]}]}}
            with launch(expected_exit=-(sig or 0)) as target:
                send_control(target, env, project, "install", settings)
                skill.write_text(f"---\nname: sample\ndescription: {description}\n---\nBody\n")
                resp = send_control(target, env, project, "reload")
                assert description in json.dumps(resp)
                body = target.turn("deliver")
                assert body.count(marker) == 1 and description in body
                if sig:
                    target.proc.send_signal(sig)
            skill.unlink()
            for base in (project, project.parent):
                assert not list((base / ".claude").glob("settings*.json"))
            body = sibling.turn("sibling")
            assert marker not in body
            assert description not in body
    with launch() as fresh:
        body = fresh.turn("fresh")
        assert all(value not in body for value in seen)
