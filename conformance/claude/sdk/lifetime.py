"""An idle Query loses its CLI child when the controller exits, including abnormal exit."""
MEMBERS = ["session.query", "skills.reload"]
REQUIRES = ["sdk"]

from contextlib import contextmanager
import json
import os
from pathlib import Path
import select
import signal
import subprocess
import sys
import tempfile
import time
from fixture import harnctl


def stopped(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return True
    return False


@contextmanager
def controller(home):
    env = dict(PATH=os.environ["PATH"], HOME=home, TMPDIR=home,
               CLAUDE_CONFIG_DIR=str(Path(home) / ".claude"), ANTHROPIC_AUTH_TOKEN="local-test",
               ANTHROPIC_BASE_URL="http://127.0.0.1:1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1")
    with subprocess.Popen([*harnctl, "sdk", "query", "--project", home, "--sdk", sys.argv[3], "--reload-skills"],
                          cwd=home, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
        try:
            assert select.select([proc.stdout], [], [], 15)[0]
            reply = json.loads(proc.stdout.readline())["response"]
            assert reply["request_id"] == "initial-skills" and reply["subtype"] == "success"
            child, = subprocess.check_output(["pgrep", "-P", str(proc.pid)], text=True).split()
            yield proc, int(child)
        finally:
            if proc.poll() is None:
                proc.kill()


with tempfile.TemporaryDirectory() as home:
    with controller(home) as (sibling, other):
        for sig in (None, signal.SIGTERM, signal.SIGKILL):
            with controller(home) as (proc, child):
                if sig is None:
                    proc.stdin.close()
                else:
                    proc.send_signal(sig)
                status = proc.wait(timeout=10)
                assert status == (0 if sig is None else -sig), status
                deadline = time.monotonic() + 8
                while not stopped(child) and time.monotonic() < deadline:
                    time.sleep(.05)
                assert stopped(child), (sig, child)
                assert sibling.poll() is None and not stopped(other)
        sibling.stdin.close()
        assert sibling.wait(timeout=10) == 0
