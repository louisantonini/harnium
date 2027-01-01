"""Inspect launch handoff and run the actual callback with synthetic native input."""
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile
import uuid


def check(kind):
    binary = Path(sys.argv[1]).resolve()
    cli = [binary, kind, f"--trace={Path(sys.argv[2]).resolve()}", "cli"]
    claude = kind == "claude"
    program = "claude" if claude else "agy"
    with tempfile.TemporaryDirectory(dir="/tmp") as work, socket.socket(socket.AF_UNIX) as channel:
        root = Path(work).resolve()
        home, project = root / "home", root / "project"
        project.mkdir()
        config = home / (".claude" if claude else ".gemini/antigravity-cli") / "settings.json"
        config.parent.mkdir(parents=True)
        config.write_text(json.dumps({"statusLine": {"type": "command", "command": "printf 'original:'; cat"}}))
        # Delegate version checks to the installed harness. Capture handoff without starting a TUI.
        env = dict(PATH=f"{root}:{os.environ['PATH']}", HOME=str(home), NATIVE=shutil.which(program))
        shim = root / program
        shim.write_text("""#!/bin/sh
if [ "$1" = --version ]; then exec "$NATIVE" --version; fi
printf '%s\\n' "${CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN-unset}" "$DISABLE_AUTOUPDATER" "$@"
""")
        shim.chmod(0o700)
        path = str(root / "test ' socket")
        channel.bind(path)
        channel.listen()
        channel.settimeout(3)
        args = [*cli, "launch", "--status-socket", path, binary]
        if claude:
            args.append("--no-auto-update")
        def launch():
            return subprocess.check_output(args, cwd=project, env=env, text=True, timeout=10).splitlines()
        plain = subprocess.check_output([*cli, "launch"], cwd=project, env=env, text=True, timeout=10)
        assert plain.splitlines() == ["unset", ""], plain
        lines = launch()
        if claude:
            assert lines[:3] == ["unset", "1", "--settings"], lines
        settings = json.loads(lines[-1].removeprefix("--settings="))
        if not claude:
            assert "altScreenMode" not in settings and settings["statusLine"]["enabled"]
        command = settings["statusLine"]["command"]
        assert "original:" not in command
        sid = str(uuid.uuid4())
        payload = json.dumps({"context_window": {"used_percentage": 43.1}, "email": "private", "model": {"id":"example","private":"excluded"},
            "workspace": {"current_dir": "/tmp/a b"}, "session_id" if claude else "conversationId": sid})
        def invoke():
            return subprocess.check_output(["/bin/sh", "-c", command], cwd=project, env=env, text=True,
                                           input=payload, timeout=5)
        assert invoke() == "original:" + payload
        with channel.accept()[0] as peer:
            expected = json.loads(payload)
            del expected["email"], expected["model"]["private"]
            if not claude:
                expected.update(cycle_mode=None, sandbox={"enabled": None})
            assert json.loads(peer.recv(16384)) == expected
        channel.close()
        assert invoke() == "original:" + payload
        config.write_text("{}")
        command = json.loads(launch()[-1].removeprefix("--settings="))["statusLine"]["command"]
        assert invoke() == ""
        if claude:
            (project / ".claude").mkdir()
            (project / ".claude/settings.json").write_text('{"statusLine":{"command":"exit 1"}}')
            settings = json.loads(launch()[-1])
            assert "statusLine" not in settings
            assert set(settings["hooks"]) == {"UserPromptSubmit"}
            env["HARNCTL_SESSION_CONTEXT"] = "launch instructions"
            args.extend(["--session-context", binary])
            for resume in (False, True):
                if resume:
                    args.extend(["--resume", sid])
                settings = json.loads(launch()[-1])
                assert "statusLine" not in settings
                command = settings["hooks"]["SessionStart"][0]["hooks"][0]["command"]
                assert json.loads(invoke()) == {"hookSpecificOutput": {
                    "hookEventName": "SessionStart", "additionalContext": "launch instructions"}}
        else:
            config.write_text('{"statusLine":{"enabled":false}}')
            assert "statusLine" not in launch()[-1]
