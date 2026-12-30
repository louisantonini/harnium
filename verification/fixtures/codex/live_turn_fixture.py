"""Publish a reviewer update while a local Responses request is in flight."""
from contextlib import contextmanager
import threading
import time
from verification.fixtures.codex.codex_fixture import CodexFixture, text_response
from verification.fixtures.codex.daemon_fixture import running_daemon


@contextmanager
def published_turn():
    seen = threading.Event()
    release = threading.Event()

    def respond(request):
        seen.set()
        assert release.wait(12)
        return text_response()

    with CodexFixture(responder=respond, model="gpt-5.4") as fx:
        cfg = fx.codex_home / "config.toml"
        cfg.write_text(cfg.read_text().replace("plugins = false", "plugins = false\nstep_model_switching = true"))
        with running_daemon(fx) as daemon:
            tid = daemon.thread()
            params = {"threadId": tid, "input": [{"type": "text", "text": "first"}]}
            turn = daemon.client.call("turn/start", params)["turn"]["id"]

            def publish():
                return daemon.cli("turn settings update", "--thread", tid, "--turn", turn,
                                  "--settings", '{"approvalsReviewer":"auto_review"}')["status"]

            try:
                assert seen.wait(8)
                assert publish() == "applied"
            finally:
                release.set()
            deadline = time.monotonic() + 8
            while daemon.client.call("thread/read", {"threadId": tid})["thread"]["status"]["type"] != "idle":
                assert time.monotonic() < deadline
                time.sleep(.05)
            yield daemon, tid, publish
