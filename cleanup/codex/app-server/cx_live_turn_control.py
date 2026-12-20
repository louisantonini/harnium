"""Turn steer and interrupt leave no residue across peers or daemon restarts."""
MEMBERS = ["protocol.turn.interrupt", "protocol.turn.steer"]

import threading
import time
from codex_fixture import CodexFixture, ResponsesServer, text_response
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
    if "hold-turn" in req.input_texts(role="user"):
        gate.wait(timeout=5)
    return text_response("ok")


with CodexFixture(responder=responder) as fx:
    cfg = fx.codex_home / "config.toml"
    original = cfg.read_bytes()
    for forced in (False, True):
        with running_daemon(fx, force_exit=forced) as daemon:
            tid = daemon.thread()
            peer = daemon.thread()

            gate.clear()
            turn = daemon.client.call("turn/start", {
                "threadId": tid,
                "input": [{"type": "text", "text": "hold-turn", "text_elements": []}],
            })["turn"]["id"]
            daemon.cli("turn steer", "--thread", tid, "--turn", turn, "--", "steer-msg")
            daemon.cli("turn interrupt", "--thread", tid, "--turn", turn)
            gate.set()
            _wait_idle(daemon, tid)
            assert "local-ok" in daemon.turn(peer, "peer-turn") or "ok" in daemon.turn(peer, "peer-turn")

        with running_daemon(fx) as fresh:
            assert "ok" in fresh.turn(fresh.thread(), "fresh-turn")
            assert cfg.read_bytes() == original
