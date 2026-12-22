"""Verify temporary hook delivery while inspecting an interactive turn."""

from pathlib import Path
import json
import secrets
import tempfile

from verification.fixtures.claude.fixture import harnctl
from verification.fixtures.claude.inspector_fixture import LoopbackMessagesServer
from verification.fixtures.claude.launch_fixture import prepare_workspace, run_session

MEMBERS = ["launch.inspect-socket", "launch.on"]


def main():
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp, LoopbackMessagesServer() as server:
        root = Path(tmp).resolve()
        ws = prepare_workspace(root, server, "project-rule", {"effortLevel": "low"})
        sock = root / "inspect.sock"
        hook = root / "hook"
        marker = secrets.token_hex(16)
        hook.write_text(f"#!/bin/sh\necho {marker}\n")
        hook.chmod(0o700)
        cmd = [*harnctl, "cli", "launch", "--inspect-socket", str(sock),
               "--on", "UserPromptSubmit", str(hook), "--", "--permission-mode", "acceptEdits"]
        run_session(cmd, ws=ws, srv=server, prompt="lifetime-hold-turn", marker="project-rule", sock=sock)
        request, = server.since(0)
        assert json.dumps(request["messages"]).count(marker) == 1


if __name__ == "__main__":
    main()
