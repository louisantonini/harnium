"""Verify the arguments received by the native interactive process at handoff."""

MEMBERS = [
    "launch.model",
    "launch.mode",
    "launch.effort",
    "launch.sandbox",
    "session.resume",
    "launch.log-file",
    "session.continue",
    "launch.prompt-interactive",
    "session.project.select",
]

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import uuid

from handoff import terminal

cli = [sys.argv[1], "antigravity", f"--trace={sys.argv[2]}"]
with tempfile.TemporaryDirectory() as work:
    home = Path(work).resolve()
    env = dict(PATH=os.environ["PATH"], HOME=str(home), XDG_CONFIG_HOME=str(home),
               XDG_CACHE_HOME=str(home), BROWSER="/usr/bin/false", TERM="xterm-256color")
    session = str(uuid.uuid4())
    args = ["--model", "gemini-4-hydrogen", "--resume", session, "--mode", "plan", "--effort", "low", "--sandbox"]
    log = home / "launch.log"
    args.extend(["--log-file", str(log)])
    with terminal(cli, env, home, *args) as proc:
        command = subprocess.check_output(["ps", "-ww", "-p", str(proc.pid), "-o", "command="],
                                          text=True, timeout=5).strip()
        assert command.split()[1:] == ["--model=gemini-4-hydrogen", f"--resume={session}",
                                       "--mode=plan", "--effort=low", f"--log-file={log}", "--sandbox"], command
        assert log.is_file()
    for conflict in ["--model=other", "--conversation=other", "--mode=auto", "--effort=high", "--no-sandbox",
                     "--continue", "-c", "--prompt-interactive=hi", "-i=hi", "--project=other"]:
        result = subprocess.run([*cli, "cli", "launch", *args, "--", conflict],
                                env=env, cwd=home, stdin=subprocess.DEVNULL, capture_output=True, timeout=10)
        assert result.returncode and not result.stdout and b"typed launch controls" in result.stderr, result.stderr
    resume_continue = subprocess.run([*cli, "cli", "launch", "--resume", session, "--continue"],
                                     env=env, cwd=home, stdin=subprocess.DEVNULL, capture_output=True, timeout=10)
    assert resume_continue.returncode and not resume_continue.stdout, resume_continue.stderr
    cont_args = ["--continue", "--project", "proj-123", "--prompt-interactive", "hello"]
    with terminal(cli, env, home, *cont_args) as proc:
        command = subprocess.check_output(["ps", "-ww", "-p", str(proc.pid), "-o", "command="],
                                          text=True, timeout=5).strip()
        assert command.split()[1:] == ["--project=proj-123", "--continue", "--prompt-interactive=hello"], command
