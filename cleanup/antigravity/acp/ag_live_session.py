"""Check disposable ACP child and workspace lifetime for session set-model and session fork."""
MEMBERS = ["acp.session.set-model", "acp.session.fork"]

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import secrets
import select
import signal
import subprocess
import sys
import tempfile
import threading
import time

from context_fixture import child, wait_for_exit
from filesystem_fixture import snapshot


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
        marker, other_marker = f"M_{secrets.token_hex(6)}", f"O_{secrets.token_hex(6)}"

        # Setup persisted sessions without trace credit.
        sid = json.loads(subprocess.check_output(
            [*setup_cli, "acp", "turn", "start", "--project", project, "--text", marker],
            env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=30,
        ))["result"]["session_id"]
        other_sid = json.loads(subprocess.check_output(
            [*setup_cli, "acp", "turn", "start", "--project", other, "--text", other_marker],
            env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=30,
        ))["result"]["session_id"]
        before_project, before_other = snapshot(project), snapshot(other)

        for bad_args in (
            ["acp", "session", "set-model", "--project", project, "--session", sid, "--expect", "wrong", "--model", "gemini-4-hydrogen-low"],
            ["acp", "session", "set-model", "--project", other, "--session", sid, "--model", "gemini-4-hydrogen-low"],
            ["acp", "session", "fork", "--project", other, "--session", sid],
        ):
            bad = subprocess.run([*cli, *bad_args], env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, timeout=30)
            assert bad.returncode != 0 and not bad.stdout, bad

        fork_id = None
        for subcmd in (
            ["acp", "session", "set-model", "--session", sid, "--expect", "gemini-3.1-pro-low", "--model", "gemini-4-hydrogen-low"],
            ["acp", "session", "fork", "--session", sid],
        ):
            for sig in (signal.SIGTERM, signal.SIGKILL, None):
                pid = None
                with subprocess.Popen([*cli, *subcmd, "--project", project],
                                      env=env, cwd=root, stdin=subprocess.DEVNULL,
                                      stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
                    try:
                        pid = child(proc, " acp")
                        if sig:
                            proc.send_signal(sig)
                        out, err = proc.communicate(timeout=40)
                        assert proc.returncode == (-sig if sig else 0), err
                        if not sig:
                            result = json.loads(out)["result"]
                            if subcmd[2] == "set-model":
                                assert result["session_id"] == sid
                                assert result["model"] == "gemini-4-hydrogen-low"
                                assert result["method"] == "session/set_model"
                                assert result["verified"] is True
                                assert result["readback"] in ("session/resume", "session/load"), result
                            else:
                                fork_id = result["session_id"]
                                assert fork_id and fork_id != sid and result["parent_id"] == sid
                                assert result["project"] == str(project), result
                    finally:
                        if proc.poll() is None:
                            proc.kill()
                            proc.wait(timeout=5)
                if pid is not None:
                    wait_for_exit(pid)
                assert not list(tmp.glob("harnctl-*"))
                assert snapshot(project) == before_project and snapshot(other) == before_other

        # Verify forked session independently without adding trace credit.
        assert fork_id is not None
        proj_ids = {s["id"] for s in json.loads(subprocess.check_output(
            [*setup_cli, "acp", "session", "list", "--project", project],
            env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=30,
        ))["result"]["sessions"]}
        other_ids = {s["id"] for s in json.loads(subprocess.check_output(
            [*setup_cli, "acp", "session", "list", "--project", other],
            env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=30,
        ))["result"]["sessions"]}
        assert {sid, fork_id} <= proj_ids and other_sid not in proj_ids
        assert other_sid in other_ids and fork_id not in other_ids
        for check_sid, expected_text in ((fork_id, marker), (sid, marker), (other_sid, other_marker)):
            proj = other if check_sid == other_sid else project
            loaded = json.loads(subprocess.check_output(
                [*setup_cli, "acp", "session", "load", "--project", proj, "--session", check_sid],
                env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=30,
            ))["result"]
            assert loaded["session_id"] == check_sid and expected_text in loaded["user_text"]
    finally:
        srv.shutdown()
