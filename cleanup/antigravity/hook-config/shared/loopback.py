"""Shared bounded loopback ACP fixture helpers for Antigravity hook cleanup checks."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import select
import signal
import subprocess
import threading
import time


class LoopbackGeminiServer(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, addr, *, tool_call=None):
        self.tool_call = tool_call
        self.requests = []
        super().__init__(addr, self._make_handler())

    def _make_handler(self):
        srv = self

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self):
                length = int(self.headers.get("content-length", 0))
                body = json.loads(self.rfile.read(length))
                srv.requests.append((self.path, body))
                contents = body.get("contents", [])
                serialized = json.dumps(contents)
                has_fr = any(any("functionResponse" in p for p in c.get("parts", [])) for c in contents)
                if "flash-lite" in self.path:
                    parts = [{"text": "title"}]
                elif "CHILD_TASK_MARKER" in serialized and "invoke_subagent" not in serialized:
                    parts = [{"text": "CHILD_OK"}]
                elif srv.tool_call is not None and not has_fr:
                    name, args = srv.tool_call(body) if callable(srv.tool_call) else srv.tool_call
                    parts = [{"functionCall": {"name": name, "args": args}}]
                else:
                    parts = [{"text": "DONE"}]
                chunk = {
                    "candidates": [{"content": {"parts": parts, "role": "model"}, "finishReason": "STOP", "index": 0}],
                    "usageMetadata": {"promptTokenCount": 8, "candidatesTokenCount": 2, "totalTokenCount": 10},
                }
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                try:
                    self.wfile.write(f"data: {json.dumps(chunk)}\n\n".encode())
                except BrokenPipeError:
                    pass

            def log_message(self, *args):
                pass

        return Handler


def isolated_env(home, tmp, url):
    return {
        "PATH": os.environ["PATH"],
        "HOME": str(home),
        "XDG_CONFIG_HOME": str(home),
        "XDG_CACHE_HOME": str(home),
        "TMPDIR": str(tmp),
        "BROWSER": "/usr/bin/false",
        "GEMINI_API_KEY": "dummy-test-key",
        "GOOGLE_GEMINI_BASE_URL": url,
        "GEMINI_API_BASE_URL": url,
        "HTTP_PROXY": "http://127.0.0.1:1",
        "HTTPS_PROXY": "http://127.0.0.1:1",
        "ALL_PROXY": "http://127.0.0.1:1",
        "NO_PROXY": "127.0.0.1,localhost",
    }


def init_dummy_auth(env, home):
    with subprocess.Popen(
        ["agy", "acp", "--disable-telemetry"],
        cwd=home,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        bufsize=0,
    ) as proc:
        try:
            for req_id, method, params in (
                (1, "initialize", {"protocolVersion": 1, "clientCapabilities": {}}),
                (2, "authenticate", {"methodId": "gemini-api-key"}),
            ):
                payload = json.dumps({"jsonrpc": "2.0", "id": req_id, "method": method, "params": params}) + "\n"
                proc.stdin.write(payload.encode())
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


def start_server(*, tool_call=None):
    srv = LoopbackGeminiServer(("127.0.0.1", 0), tool_call=tool_call)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv


def find_child(ppid, fragment, timeout=10):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        listing = subprocess.check_output(["ps", "-axo", "ppid=,pid=,command="], text=True, timeout=5)
        for line in listing.splitlines():
            fields = line.split(None, 2)
            if len(fields) == 3 and fields[0] == str(ppid) and fragment in fields[2]:
                return int(fields[1])
        time.sleep(0.02)
    raise AssertionError(f"no child matching {fragment!r} for ppid={ppid}")


def wait_for_exit(pid, timeout=10):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return
        time.sleep(0.05)
    raise AssertionError(f"process {pid} survived caller exit")


def cleanup_pid(pid):
    if pid is None:
        return
    try:
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
