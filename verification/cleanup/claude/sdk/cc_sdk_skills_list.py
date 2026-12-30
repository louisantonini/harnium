"""SDK skills.list leaves no child processes, settings files, or stale skills after EOF, SIGTERM, or SIGKILL."""
MEMBERS = ["skills.list"]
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


def command_names(client, request_id):
    client.send({"type": "control_request", "request_id": request_id, "request": {"subtype": "supported_commands"}})
    return {cmd["name"] for cmd in client.wait("control_response", request_id)}


with clients(sys.argv[3]) as (project, launch, _):
    skill_dir = project / ".claude" / "skills"
    skill_dir.mkdir(parents=True)

    with launch("--list-skills") as sibling:
        sibling.wait("control_response", "initial-commands")
        for sig in (None, signal.SIGTERM, signal.SIGKILL):
            skill_name = f"probe-{secrets.token_hex(4)}"
            skill_file = skill_dir / skill_name / "SKILL.md"
            skill_file.parent.mkdir(parents=True)
            skill_file.write_text(f"---\nname: {skill_name}\ndescription: Probe skill\n---\n")

            with launch("--list-skills", expected_exit=-(sig or 0)) as target:
                initial = {cmd["name"] for cmd in target.wait("control_response", "initial-commands")}
                assert skill_name in initial, initial
                child, = subprocess.check_output(["pgrep", "-P", str(target.proc.pid)], text=True).split()
                if sig:
                    target.proc.send_signal(sig)

            deadline = time.monotonic() + 8
            while not exited(int(child)) and time.monotonic() < deadline:
                time.sleep(0.05)
            assert exited(int(child)), (sig, child)

            skill_file.unlink()
            skill_file.parent.rmdir()
            for base in (project, project.parent):
                assert not list((base / ".claude").glob("settings*.json"))

            assert skill_name not in command_names(sibling, f"sib-{sig}")

    with launch("--list-skills") as fresh:
        initial = {cmd["name"] for cmd in fresh.wait("control_response", "initial-commands")}
        assert not any(name.startswith("probe-") for name in initial), initial
