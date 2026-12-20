"""Turn events and stream observation leave no residue across peers or daemon restarts."""
MEMBERS = ["protocol.turn.events", "protocol.turn.events.stream"]

import json
import subprocess
import sys
import threading
import time
from pathlib import Path
from codex_fixture import CodexFixture, text_response
from daemon_fixture import running_daemon


def _wait_idle(daemon, thread_id):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        state = daemon.client.call("thread/read", {"threadId": thread_id, "includeTurns": False})
        if state["thread"]["status"]["type"] == "idle":
            return
        time.sleep(0.05)
    raise AssertionError("timed out waiting for thread idle")


gate = threading.Event()


def responder(req):
    if "stream-probe" in req.input_texts(role="user"):
        gate.wait(timeout=5)
    return text_response("ok")


with CodexFixture(responder=responder) as fx:
    cfg = fx.codex_home / "config.toml"
    original = cfg.read_bytes()
    trace = [f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else []
    for forced in (False, True):
        with running_daemon(fx, force_exit=forced) as daemon:
            tid = daemon.thread()
            peer = daemon.thread()

            daemon.turn(tid, "bounded-probe")
            res = daemon.cli("turn events", "--thread", tid, "--timeout-ms", "200")
            assert isinstance(res, dict)

            gate.clear()
            turn = daemon.client.call("turn/start", {
                "threadId": tid,
                "input": [{"type": "text", "text": "stream-probe", "text_elements": []}],
            })["turn"]["id"]
            proc = subprocess.Popen(
                [Path(sys.argv[1]).resolve(), "codex", *trace, "app-server", "turn", "events", "stream",
                 "--socket", daemon.socket, "--thread", tid, "--turn", turn],
                cwd=fx.project,
                env=fx.env,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            time.sleep(0.2)
            gate.set()
            out, err = proc.communicate(timeout=10)
            assert proc.returncode == 0, err
            assert out.strip()
            for line in out.strip().splitlines():
                json.loads(line)
            _wait_idle(daemon, tid)
            assert "ok" in daemon.turn(peer, "peer-turn")

        with running_daemon(fx) as fresh:
            assert "ok" in fresh.turn(fresh.thread(), "fresh-turn")
            assert cfg.read_bytes() == original
