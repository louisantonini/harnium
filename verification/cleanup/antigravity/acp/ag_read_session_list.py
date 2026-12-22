"""Check disposable ACP child and workspace isolation for session list."""
MEMBERS = ["acp.session.list"]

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


class DummyGeminiHandler(BaseHTTPRequestHandler):
    def do_POST(self):
        n = int(self.headers.get("content-length", 0))
        self.rfile.read(n)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        chunk = {
            "candidates": [{"content": {"parts": [{"text": "OK"}], "role": "model"}, "finishReason": "STOP", "index": 0}],
            "usageMetadata": {"promptTokenCount": 8, "candidatesTokenCount": 2, "totalTokenCount": 10},
        }
        self.wfile.write(f"data: {json.dumps(chunk)}\n\n".encode())

    def log_message(self, *args):
        pass


class ThreadedServer(ThreadingHTTPServer):
    daemon_threads = True


binary = Path(sys.argv[1]).resolve()
cli = [binary, "antigravity", f"--trace={Path(sys.argv[2]).resolve()}"]
setup_cli = [binary, "antigravity"]

with tempfile.TemporaryDirectory() as work, ThreadedServer(("127.0.0.1", 0), DummyGeminiHandler) as srv:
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

        for sig in (signal.SIGTERM, signal.SIGKILL, None):
            pid = None
            with subprocess.Popen([*cli, "acp", "session", "list", "--project", project], env=env, cwd=root,
                                  stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
                try:
                    pid = child(proc, " acp")
                    if sig:
                        proc.send_signal(sig)
                    out, err = proc.communicate(timeout=40)
                    assert proc.returncode == (-sig if sig else 0), err
                    if not sig:
                        result = json.loads(out)["result"]
                        assert result["project"] == str(project) and result["sessions"] == [], result
                finally:
                    if proc.poll() is None:
                        proc.kill()
                        proc.wait(timeout=5)
            if pid is not None:
                wait_for_exit(pid)
            assert not list(tmp.glob("harnctl-*"))
            assert snapshot(project) == before_project and snapshot(other) == before_other

        # Setup persisted sessions in project and sibling without trace credit.
        sid = json.loads(subprocess.check_output(
            [*setup_cli, "acp", "turn", "start", "--project", project, "--text", "seed project"],
            env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=30,
        ))["result"]["session_id"]
        other_sid = json.loads(subprocess.check_output(
            [*setup_cli, "acp", "turn", "start", "--project", other, "--text", "seed other"],
            env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=30,
        ))["result"]["session_id"]

        out = subprocess.check_output(
            [*cli, "acp", "session", "list", "--project", project],
            env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=30,
        )
        result = json.loads(out)["result"]
        ids = [s["id"] for s in result["sessions"]]
        assert ids == [sid] and other_sid not in ids, result
        assert all(s["cwd"] == str(project) for s in result["sessions"]), result
        assert not list(tmp.glob("harnctl-*"))
        assert snapshot(project) == before_project and snapshot(other) == before_other
    finally:
        srv.shutdown()
