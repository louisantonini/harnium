"""Check the exact disposable AGY child on normal and abnormal caller exit."""
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time

from verification.fixtures.filesystem_fixture import snapshot


def child(proc, fragment):
    deadline = time.monotonic() + 10
    while proc.poll() is None and time.monotonic() < deadline:
        listing = subprocess.check_output(["ps", "-axo", "ppid=,pid=,command="], text=True)
        for line in listing.splitlines():
            fields = line.split(None, 2)
            if len(fields) == 3 and fields[0] == str(proc.pid) and fragment in fields[2]:
                return int(fields[1])
        time.sleep(.02)
    raise AssertionError("no disposable AGY child observed")


def wait_for_exit(pid):
    for _ in range(150):
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return
        time.sleep(.1)
    raise AssertionError("AGY child survived caller exit")


def check(args, fragment, *, skill=None):
    cli = [Path(sys.argv[1]).resolve(), "antigravity", f"--trace={Path(sys.argv[2]).resolve()}"]
    with tempfile.TemporaryDirectory() as work:
        root = Path(work).resolve()
        project = root / "project"
        project.mkdir()
        if skill:
            file = project / ".agents" / "skills" / skill / "SKILL.md"
            file.parent.mkdir(parents=True)
            file.write_text(f"---\nname: {skill}\ndescription: Check scope.\n---\nNo actions.\n")
        before = snapshot(project)
        env = dict(os.environ, TMPDIR=str(root), BROWSER="/usr/bin/false")
        for sig in (signal.SIGTERM, signal.SIGKILL, None):
            with subprocess.Popen([*cli, *args, "--project", project], env=env, cwd=root,
                                  stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
                try:
                    pid = child(proc, fragment)
                    if sig:
                        proc.send_signal(sig)
                    out, err = proc.communicate(timeout=80)
                    assert proc.returncode == (-sig if sig else 0), err
                    if not sig:
                        result = json.loads(out)["result"]
                        if skill:
                            assert any(s["name"] == skill for s in result["skills"])
                        else:
                            assert result["session_id"]
                finally:
                    if proc.poll() is None:
                        proc.kill()
            wait_for_exit(pid)
            assert not list(root.glob("harnctl-acp-*"))
            assert snapshot(project) == before
