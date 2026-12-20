"""Loopback Responses server, stdio/daemon helpers, and isolated fixture utilities for Codex hook tests."""
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import queue
import subprocess
import threading
import time

TIMEOUT_SEC = 30


class LocalResponses(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(length) if length else b"{}"
        body = json.loads(raw.decode("utf-8"))
        if not self.path.endswith("/responses"):
            self.server.unexpected.append((self.path, body))
            self.send_response(404)
            self.end_headers()
            return
        with self.server.lock:
            self.server.requests.append(body)
            index = len(self.server.requests)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        def emit(payload):
            self.wfile.write(f"data: {json.dumps(payload)}\n\n".encode("utf-8"))
            self.wfile.flush()

        resp_id = f"resp-{index}"
        emit({"type": "response.created", "response": {"id": resp_id}})
        emit({
            "type": "response.output_item.done",
            "item": {
                "type": "message",
                "role": "assistant",
                "id": f"msg-{index}",
                "content": [{"type": "output_text", "text": f"local-ok-{index}"}],
            },
        })
        emit({
            "type": "response.completed",
            "response": {
                "id": resp_id,
                "usage": {
                    "input_tokens": 12,
                    "input_tokens_details": None,
                    "output_tokens": 3,
                    "output_tokens_details": None,
                    "total_tokens": 15,
                },
            },
        })


class AppServerClient:
    def __init__(self, proc):
        self.proc = proc
        self.next_id = 1
        self.messages = queue.Queue()
        self.stderr_lines = []
        self._stdout_thread = threading.Thread(target=self._read_stdout, daemon=True)
        self._stderr_thread = threading.Thread(target=self._read_stderr, daemon=True)
        self._stdout_thread.start()
        self._stderr_thread.start()

    def _read_stdout(self):
        for line in self.proc.stdout:
            text = line.strip()
            if text:
                self.messages.put(json.loads(text))
        self.messages.put(None)

    def _read_stderr(self):
        for line in self.proc.stderr:
            self.stderr_lines.append(line.rstrip("\n"))

    def _send(self, payload):
        self.proc.stdin.write(json.dumps(payload) + "\n")
        self.proc.stdin.flush()

    def _next_message(self, timeout=TIMEOUT_SEC):
        try:
            msg = self.messages.get(timeout=timeout)
        except queue.Empty as exc:
            raise AssertionError(
                f"Timed out waiting for app-server message; stderr:\n{self.stderr()}"
            ) from exc
        if msg is None:
            raise AssertionError(
                f"app-server closed stdout unexpectedly (rc={self.proc.poll()}); stderr:\n{self.stderr()}"
            )
        return msg

    def request(self, method, params=None):
        req_id = self.next_id
        self.next_id += 1
        payload = {"jsonrpc": "2.0", "id": req_id, "method": method}
        if params is not None:
            payload["params"] = params
        self._send(payload)
        notifications = []
        while True:
            msg = self._next_message()
            if msg.get("id") == req_id and ("result" in msg or "error" in msg):
                if "error" in msg:
                    raise AssertionError(f"{method} failed: {msg['error']}; stderr:\n{self.stderr()}")
                return msg["result"], notifications
            notifications.append(msg)

    def notify(self, method, params=None):
        payload = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            payload["params"] = params
        self._send(payload)

    def read_until(self, predicate, initial=None):
        collected = list(initial or [])
        if any(predicate(msg) for msg in collected):
            return collected
        while True:
            msg = self._next_message()
            collected.append(msg)
            if predicate(msg):
                return collected

    def close(self):
        if self.proc.stdin and not self.proc.stdin.closed:
            self.proc.stdin.close()
        rc = self.proc.wait(timeout=TIMEOUT_SEC)
        self._stdout_thread.join(timeout=5)
        self._stderr_thread.join(timeout=5)
        assert rc == 0, f"app-server exited with {rc}; stderr:\n{self.stderr()}"

    def stderr(self):
        return "\n".join(self.stderr_lines)


def run_cli(binary, args, *, env, cwd):
    return subprocess.run(
        [str(binary), *args],
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=30,
    )


def read_jsonl(path):
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]


def hook_notifications(messages, method, event_name):
    return [
        m["params"]
        for m in messages
        if m.get("method") == method and m.get("params", {}).get("run", {}).get("eventName") == event_name
    ]


def isolated_env(home, tmpdir, codex_home):
    """Build an isolated environment with local-only loopback proxy exemptions."""
    return {
        "PATH": os.environ["PATH"],
        "HOME": str(home),
        "TMPDIR": str(tmpdir),
        "CODEX_HOME": str(codex_home),
        "CODEX_SQLITE_HOME": str(codex_home),
        "HTTP_PROXY": "http://127.0.0.1:1",
        "HTTPS_PROXY": "http://127.0.0.1:1",
        "ALL_PROXY": "http://127.0.0.1:1",
        "NO_PROXY": "127.0.0.1,localhost",
        "http_proxy": "http://127.0.0.1:1",
        "https_proxy": "http://127.0.0.1:1",
        "all_proxy": "http://127.0.0.1:1",
        "no_proxy": "127.0.0.1,localhost",
        "NO_COLOR": "1",
    }


def write_local_config(codex_home, port, *, trusted_projects=(), extra_toml=""):
    """Write an isolated offline config.toml targeting the loopback Responses server."""
    lines = [
        'model = "mock-model"',
        'model_provider = "mock_provider"',
        'approval_policy = "never"',
        'sandbox_mode = "read-only"',
        "check_for_update_on_startup = false",
        'cli_auth_credentials_store = "ephemeral"',
        "",
        "[analytics]",
        "enabled = false",
        "",
        "[feedback]",
        "enabled = false",
        "",
        "[otel]",
        'exporter = "none"',
        'trace_exporter = "none"',
        'metrics_exporter = "none"',
        "",
        "[model_providers.mock_provider]",
        'name = "Local mock responses provider"',
        f'base_url = "http://127.0.0.1:{port}/v1"',
        'wire_api = "responses"',
        "requires_openai_auth = false",
        "supports_websockets = false",
        "request_max_retries = 0",
        "stream_max_retries = 0",
    ]
    for proj in trusted_projects:
        lines.extend(["", f"[projects.{json.dumps(str(proj))}]", 'trust_level = "trusted"'])
    if extra_toml.strip():
        lines.extend(["", extra_toml.strip()])
    cfg_path = Path(codex_home) / "config.toml"
    cfg_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return cfg_path


def make_context_hook_script(script_path, log_path, event_name, context_text):
    """Create a Python hook script that logs its JSON stdin payload and emits additionalContext."""
    script_path = Path(script_path)
    log_path = Path(log_path)
    script_path.write_text(
        f"""#!/usr/bin/env python3
import json
from pathlib import Path
import sys

event = json.load(sys.stdin)
with Path({json.dumps(str(log_path))}).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(event) + "\\n")
print(json.dumps({{
    "hookSpecificOutput": {{
        "hookEventName": {json.dumps(event_name)},
        "additionalContext": {json.dumps(context_text)},
    }}
}}))
""",
        encoding="utf-8",
    )
    script_path.chmod(0o700)
    return script_path


@contextmanager
def loopback_responses_server():
    """Run a local loopback Responses SSE server capturing all requests."""
    server = ThreadingHTTPServer(("127.0.0.1", 0), LocalResponses)
    server.lock = threading.Lock()
    server.requests = []
    server.unexpected = []
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield server
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=5)


@contextmanager
def stdio_app_server(cwd, env, *, client_name="harnctl-codex-hook-test", strict_config=True):
    """Start an isolated `codex app-server --listen stdio://` subprocess and initialize it."""
    cmd = ["codex", "app-server", "--listen", "stdio://"]
    if strict_config:
        cmd.append("--strict-config")
    proc = subprocess.Popen(
        cmd,
        cwd=cwd,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        bufsize=1,
    )
    client = AppServerClient(proc)
    try:
        init_res, _ = client.request(
            "initialize",
            {"clientInfo": {"name": client_name, "version": "0.1.0"}, "capabilities": None},
        )
        assert isinstance(init_res, dict) and init_res, init_res
        client.notify("initialized")
        yield client
        client.close()
    except Exception:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)
        raise


def run_stdio_turn(
    client,
    server,
    cwd,
    prompt,
    *,
    thread_id=None,
    model="mock-model",
    model_provider="mock_provider",
    sandbox="read-only",
):
    """Execute one turn over stdio App Server and return (thread_id, turn_id, events, new_requests)."""
    with server.lock:
        before = len(server.requests)
    initial = []
    if thread_id is None:
        thread_res, thread_notes = client.request(
            "thread/start",
            {
                "model": model,
                "modelProvider": model_provider,
                "cwd": str(cwd),
                "approvalPolicy": "never",
                "sandbox": sandbox,
            },
        )
        thread_id = thread_res["thread"]["id"]
        initial.extend(thread_notes)
    turn_res, turn_notes = client.request(
        "turn/start",
        {"threadId": thread_id, "input": [{"type": "text", "text": prompt}]},
    )
    turn_id = turn_res["turn"]["id"]
    events = client.read_until(
        lambda m: m.get("method") == "turn/completed"
        and m.get("params", {}).get("turn", {}).get("id") == turn_id,
        initial=initial + turn_notes,
    )
    with server.lock:
        new_requests = list(server.requests[before:])
    return thread_id, turn_id, events, new_requests


@contextmanager
def unix_daemon(sock_path, cwd, env, *, force_exit=False, strict_config=True):
    """Start an isolated `codex app-server --listen unix://<sock>` daemon."""
    sock_path = Path(sock_path)
    cmd = ["codex", "app-server", "--listen", f"unix://{sock_path}"]
    if strict_config:
        cmd.append("--strict-config")
    proc = subprocess.Popen(
        cmd,
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )
    try:
        deadline = time.monotonic() + 10.0
        while not sock_path.is_socket():
            if proc.poll() is not None:
                err = proc.stderr.read().decode("utf-8", errors="replace")
                raise AssertionError(f"unix daemon exited early ({proc.returncode}): {err}")
            if time.monotonic() >= deadline:
                raise AssertionError("timed out waiting for unix daemon socket")
            time.sleep(0.05)
        yield proc
    finally:
        if proc.poll() is None:
            if force_exit:
                proc.kill()
            else:
                proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=5)


def snapshot_tree(root):
    """Capture relative paths, symlink targets, and file bytes under a directory."""
    root = Path(root)
    entries = {}
    for path in sorted(root.rglob("*")):
        rel = str(path.relative_to(root))
        if path.is_symlink():
            entries[rel] = ("symlink", os.readlink(path))
        elif path.is_file():
            entries[rel] = ("file", path.read_bytes())
        elif path.is_dir():
            entries[rel] = ("dir", None)
    return entries
