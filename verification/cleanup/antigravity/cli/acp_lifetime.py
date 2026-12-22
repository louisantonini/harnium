"""Independent idle ACP children stop on loss of their respective stdin writers."""
MEMBERS = ["launch.acp"]

import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
from verification.fixtures.antigravity.handoff import acp

cli = [Path(sys.argv[1]).resolve(), "antigravity", *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else [])]
with tempfile.TemporaryDirectory() as home:
    env = dict(PATH=os.environ["PATH"], HOME=home, XDG_CONFIG_HOME=home, XDG_CACHE_HOME=home,
               BROWSER="/usr/bin/false", TERM="xterm-256color")
    with acp(cli, env, home) as sibling:
        for sig in (None, signal.SIGTERM, signal.SIGKILL):
            with acp(cli, env, home) as target:
                if sig is None:
                    target.stdin.close()
                else:
                    # Only this disposable caller retains the write end of the ACP pipe.
                    with subprocess.Popen([sys.executable, "-c", "import sys; sys.stdin.read()"],
                                          stdin=subprocess.PIPE, stdout=target.stdin) as caller:
                        target.stdin.close()
                        caller.send_signal(sig)
                        assert caller.wait(timeout=5) == -sig
                assert target.wait(timeout=8) == 0
                assert sibling.poll() is None
        sibling.stdin.close()
        assert sibling.wait(timeout=8) == 0
    with acp(cli, env, home) as fresh:
        fresh.stdin.close()
        assert fresh.wait(timeout=8) == 0
