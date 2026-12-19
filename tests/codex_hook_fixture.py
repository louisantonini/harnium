"""Loopback Responses server and stdio client for isolated Codex hook tests."""
from http.server import BaseHTTPRequestHandler
import json
import queue
import subprocess
import threading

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
