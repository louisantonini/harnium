"""An idle Query loses its CLI child when the controller exits, including abnormal exit."""
MEMBERS = ["session.query", "session.startup", "plugins.reload", "session.reinitialize", "context"]
REQUIRES = ["sdk"]

from contextlib import contextmanager
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
from fixture import harnctl
from query_fixture import Client


def stopped(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return True
    return False


@contextmanager
def controller(home, warm=False):
    env = dict(PATH=os.environ["PATH"], HOME=home, TMPDIR=home,
               CLAUDE_CONFIG_DIR=str(Path(home) / ".claude"), ANTHROPIC_AUTH_TOKEN="local-test",
               ANTHROPIC_BASE_URL="http://127.0.0.1:1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1")
    flags = ["--startup", "--reload-plugins", "--reinitialize", "--context", "summary"] if warm else ["--reload-skills"]
    with subprocess.Popen([*harnctl, "sdk", "query", "--project", home, "--sdk", sys.argv[3], *flags],
                          cwd=home, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
        try:
            client = Client(proc)
            for key in (["startup", "plugins", "reinitialize", "context"] if warm else ["skills"]):
                client.wait("control_response", "initial-" + key)
            child, = subprocess.check_output(["pgrep", "-P", str(proc.pid)], text=True).split()
            yield client, int(child)
        finally:
            if proc.poll() is None:
                proc.kill()


def check_plugins(client, plugin=None):
    options = {"addPlugins": [{"type": "local", "path": str(plugin)}]} if plugin else {}
    client.send(dict(type="control_request", request_id="reload", request=dict(subtype="reload_plugins", options=options)))
    response = client.wait("control_response", "reload")
    assert any(p["name"] == "lifetime-example" for p in response["plugins"]) == bool(plugin)


with tempfile.TemporaryDirectory() as home:
    plugin = Path(home) / "plugin"
    manifest = plugin / ".claude-plugin/plugin.json"
    manifest.parent.mkdir(parents=True)
    manifest.write_text(json.dumps({"name": "lifetime-example"}))
    with controller(home) as (sibling, other):
        for sig in (None, signal.SIGTERM, signal.SIGKILL):
            with controller(home, warm=True) as (target, child):
                check_plugins(target, plugin)
                proc = target.proc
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
                check_plugins(sibling)
                assert sibling.proc.poll() is None and not stopped(other)
        sibling.proc.stdin.close()
        assert sibling.proc.wait(timeout=10) == 0
    with controller(home) as (fresh, _):
        check_plugins(fresh)
        fresh.proc.stdin.close()
        assert fresh.proc.wait(timeout=10) == 0
