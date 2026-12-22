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

import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import uuid

from verification.fixtures.antigravity.handoff import terminal

cli = [sys.argv[1], "antigravity", f"--trace={sys.argv[2]}"]
with tempfile.TemporaryDirectory() as work:
    home = Path(work).resolve()
    env = dict(PATH=os.environ["PATH"], HOME=str(home), XDG_CONFIG_HOME=str(home),
               XDG_CACHE_HOME=str(home), BROWSER="/usr/bin/false", TERM="xterm-256color")

    # Verify full --effort and --mode enum parity against native `agy --help`.
    native_help = subprocess.run(
        ["agy", "--help"], cwd=home, env=env, stdin=subprocess.DEVNULL,
        capture_output=True, text=True, timeout=10,
    )
    help_text = native_help.stdout + "\n" + native_help.stderr
    effort_match = re.search(r"--effort\s+.*?\(([^)]+)\)", help_text)
    mode_match = re.search(r"--mode\s+.*?\(([^)]+)\)", help_text)
    assert effort_match and mode_match, help_text
    native_efforts = [v.strip() for v in effort_match.group(1).split("|")]
    native_modes = [v.strip() for v in mode_match.group(1).split(",")]

    caps = json.loads(subprocess.check_output(
        [sys.argv[1], "antigravity", "bindings"], cwd=home, env=env,
        stdin=subprocess.DEVNULL, text=True, timeout=15,
    ))["result"]
    inputs = {i["name"]: i for i in caps["interfaces"]["cli"]["launch.interactive"]["contract"]["inputs"]}
    assert inputs["effort"]["choices"] == native_efforts, (inputs["effort"]["choices"], native_efforts)
    assert set(inputs["mode"]["choices"]) == set(native_modes), (inputs["mode"]["choices"], native_modes)

    # Reject invalid choices before invoking native agy.
    for bad in (["--effort", "ultra"], ["--mode", "manual"]):
        res = subprocess.run([*cli, "cli", "launch", *bad], cwd=home, env=env,
                             stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=10)
        assert res.returncode != 0 and not res.stdout, (bad, res)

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

    # Exercise every remaining native --effort and --mode choice in real agy handoff.
    for idx, effort in enumerate(["none", "medium", "high", "xhigh", "max"]):
        mode = native_modes[idx % len(native_modes)]
        with terminal(cli, env, home, "--mode", mode, "--effort", effort) as proc:
            command = subprocess.check_output(["ps", "-ww", "-p", str(proc.pid), "-o", "command="],
                                              text=True, timeout=5).strip()
            assert command.split()[1:] == [f"--mode={mode}", f"--effort={effort}"], command

    cont_args = ["--continue", "--project", "proj-123", "--prompt-interactive", "hello"]
    with terminal(cli, env, home, *cont_args) as proc:
        command = subprocess.check_output(["ps", "-ww", "-p", str(proc.pid), "-o", "command="],
                                          text=True, timeout=5).strip()
        assert command.split()[1:] == ["--project=proj-123", "--continue", "--prompt-interactive=hello"], command
