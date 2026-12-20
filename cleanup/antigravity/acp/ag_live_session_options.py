"""Check disposable ACP child and workspace lifetime for mode config-option and thought-level."""
MEMBERS = ["acp.session.mode.config-option", "acp.session.thought-level"]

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

from context_fixture import child, wait_for_exit
from filesystem_fixture import snapshot


class HoldableGeminiServer(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, addr):
        self.hold = False
        self.requests = []
        self.entered = threading.Event()
        self.release = threading.Event()
        super().__init__(addr, self._make_handler())

    def _make_handler(self):
        srv = self

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self):
                n = int(self.headers.get("content-length", 0))
                self.rfile.read(n)
                srv.requests.append(self.path)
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


def init_dummy_auth(env, home):
    with subprocess.Popen(
        ["agy", "acp", "--disable-telemetry"],
        cwd=home, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL, bufsize=0,
    ) as proc:
        try:
            for req_id, method, params in (
                (1, "initialize", {"protocolVersion": 1, "clientCapabilities": {}}),
                (2, "authenticate", {"methodId": "gemini-api-key"}),
            ):
                proc.stdin.write((json.dumps({"jsonrpc": "2.0", "id": req_id, "method": method, "params": params}) + "\n").encode())
                deadline = time.monotonic() + 15
                while time.monotonic() < deadline:
                    if select.select([proc.stdout], [], [], max(0.05, deadline - time.monotonic()))[0]:
                        line = proc.stdout.readline().decode()
                        if line and json.loads(line).get("id") == req_id:
                            break
                else:
                    raise TimeoutError(f"agy acp {method} timed out")
        finally:
            if proc.stdin:
                proc.stdin.close()
            if proc.poll() is None:
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)


cli = [Path(sys.argv[1]).resolve(), "antigravity", f"--trace={Path(sys.argv[2]).resolve()}"]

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

        for flag, key, value in (
            ("--mode", "mode", "plan"),
            ("--effort", "thought_level", "high"),
        ):
            before_reqs = len(srv.requests)
            bad = subprocess.run(
                [*cli, "acp", "turn", "start", "--project", project, flag, "unavailable", "--text", "never submit"],
                env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, timeout=30,
            )
            assert bad.returncode != 0 and not bad.stdout, bad
            assert len(srv.requests) == before_reqs, "invalid option should fail before model request"

            for sig in (signal.SIGTERM, signal.SIGKILL, None):
                pid = None
                srv.entered.clear()
                srv.release.clear()
                srv.hold = sig is not None
                with subprocess.Popen(
                    [*cli, "acp", "turn", "start", "--project", project, flag, value, "--text", "Reply OK. No tools."],
                    env=env, cwd=root, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                ) as proc:
                    try:
                        pid = child(proc, " acp")
                        if sig:
                            assert srv.entered.wait(timeout=15), f"turn never reached model call for {flag}"
                            proc.send_signal(sig)
                            srv.release.set()
                        out, err = proc.communicate(timeout=40)
                        assert proc.returncode == (-sig if sig else 0), err
                        if not sig:
                            result = json.loads(out)["result"]
                            assert result["session_id"] and result["stop_reason"] == "end_turn", result
                            assert result["settings"] == {key: value}, result
                    finally:
                        srv.release.set()
                        if proc.poll() is None:
                            proc.kill()
                            proc.wait(timeout=5)
                if pid is not None:
                    wait_for_exit(pid)
                assert not list(tmp.glob("harnctl-*"))
                assert snapshot(project) == before_project and snapshot(other) == before_other
    finally:
        srv.release.set()
        srv.shutdown()
