"""Check disposable ACP child and workspace lifetime for session close."""
MEMBERS = ["acp.session.close"]

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import select
import signal
import subprocess
import sys
import tempfile
import threading
import time

from verification.fixtures.antigravity.context_fixture import child, wait_for_exit
from verification.fixtures.filesystem_fixture import snapshot
from verification.fixtures.antigravity.loopback_fixture import init_dummy_auth


class HoldableGeminiServer(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, addr):
        self.hold = False
        self.entered = threading.Event()
        self.release = threading.Event()
        super().__init__(addr, self._make_handler())

    def _make_handler(self):
        srv = self

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self):
                n = int(self.headers.get("content-length", 0))
                self.rfile.read(n)
                if srv.hold and "flash-lite" not in self.path:
                    srv.entered.set()
                    srv.release.wait(timeout=20)
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                chunk = {
                    "candidates": [{"content": {"parts": [{"text": "OK"}], "role": "model"}, "finishReason": "STOP", "index": 0}],
                    "usageMetadata": {"promptTokenCount": 8, "candidatesTokenCount": 2, "totalTokenCount": 10},
                }
                try:
                    self.wfile.write(f"data: {json.dumps(chunk)}\n\n".encode())
                except BrokenPipeError:
                    pass

            def log_message(self, *args):
                pass

        return Handler


binary = Path(sys.argv[1]).resolve()
cli = [binary, "antigravity", f"--trace={Path(sys.argv[2]).resolve()}"]
setup_cli = [binary, "antigravity"]

with tempfile.TemporaryDirectory() as work, HoldableGeminiServer(("127.0.0.1", 0)) as srv:
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    try:
        root = Path(work).resolve()
        home, tmp, project, other = root / "home", root / "tmp", root / "project", root / "other"
        for d in (home, tmp, project, other):
            d.mkdir()
        url = f"http://127.0.0.1:{srv.server_port}"
        env = dict(
            PATH=os.environ["PATH"], HOME=str(home), XDG_CONFIG_HOME=str(home), XDG_CACHE_HOME=str(home),
            TMPDIR=str(tmp), BROWSER="/usr/bin/false", GEMINI_API_KEY="dummy-test-key",
            GOOGLE_GEMINI_BASE_URL=url, GEMINI_API_BASE_URL=url,
            HTTP_PROXY="http://127.0.0.1:1", HTTPS_PROXY="http://127.0.0.1:1",
            ALL_PROXY="http://127.0.0.1:1", NO_PROXY="127.0.0.1,localhost",
        )
        init_dummy_auth(env, home)
        before_project, before_other = snapshot(project), snapshot(other)

        # Seed a sibling session in project to verify close does not disrupt other sessions.
        sibling_sid = json.loads(subprocess.check_output(
            [*setup_cli, "acp", "turn", "start", "--project", project, "--text", "sibling keep"],
            env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=30,
        ))["result"]["session_id"]

        for sig in (signal.SIGTERM, signal.SIGKILL, None):
            pid = None
            srv.entered.clear()
            srv.release.clear()
            srv.hold = sig is not None
            with subprocess.Popen(
                [*cli, "acp", "turn", "events", "--close", "--text", "Reply OK. No tools.", "--project", project],
                env=env, cwd=root, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            ) as proc:
                try:
                    pid = child(proc, " acp")
                    if sig:
                        assert srv.entered.wait(timeout=15), "turn never reached model call"
                        proc.send_signal(sig)
                        srv.release.set()
                    out, err = proc.communicate(timeout=40)
                    assert proc.returncode == (-sig if sig else 0), err
                    if not sig:
                        events = [json.loads(line) for line in out.decode().splitlines() if line.strip()]
                        assert events[0]["result"]["event"] == "session_created", events
                        assert any(e["result"].get("event") == "turn_completed" for e in events), events
                        assert events[-1]["result"]["event"] == "session_closed", events
                finally:
                    srv.release.set()
                    if proc.poll() is None:
                        proc.kill()
                        proc.wait(timeout=5)
            if pid is not None:
                wait_for_exit(pid)
            assert not list(tmp.glob("harnctl-*"))
            assert snapshot(project) == before_project and snapshot(other) == before_other

        # Verify sibling session still loads cleanly.
        loaded = json.loads(subprocess.check_output(
            [*setup_cli, "acp", "session", "load", "--project", project, "--session", sibling_sid],
            env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=30,
        ))["result"]
        assert loaded["session_id"] == sibling_sid and "sibling keep" in loaded["user_text"]
    finally:
        srv.release.set()
        srv.shutdown()
