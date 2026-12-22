"""Reusable isolated Codex test environment and local fake Responses endpoint."""
from dataclasses import dataclass
import gzip
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading

REVISION = os.environ["HARNCTL_TARGET_REVISION"]

try:
    from compression import zstd as _zstd
except ImportError:  # pragma: no cover - Python < 3.14 fallback
    _zstd = None

DEFAULT_MODEL = "gpt-5.4"


def ev_response_created(response_id="resp_local_1"):
    return {"type": "response.created", "response": {"id": response_id}}


def ev_message_item_added(item_id="msg_local_1", text=""):
    return {
        "type": "response.output_item.added",
        "item": {
            "type": "message",
            "role": "assistant",
            "id": item_id,
            "content": [{"type": "output_text", "text": text}],
        },
    }


def ev_output_text_delta(delta):
    return {"type": "response.output_text.delta", "delta": delta}


def ev_assistant_message(text, item_id="msg_local_1"):
    return {
        "type": "response.output_item.done",
        "item": {
            "type": "message",
            "role": "assistant",
            "id": item_id,
            "content": [{"type": "output_text", "text": text}],
        },
    }


def ev_function_call(call_id, name, arguments):
    if not isinstance(arguments, str):
        arguments = json.dumps(arguments)
    return {
        "type": "response.output_item.done",
        "item": {
            "type": "function_call",
            "call_id": call_id,
            "name": name,
            "arguments": arguments,
        },
    }


def ev_custom_tool_call(call_id, name, input_text):
    return {
        "type": "response.output_item.done",
        "item": {
            "type": "custom_tool_call",
            "call_id": call_id,
            "name": name,
            "input": input_text,
        },
    }


def ev_completed(response_id="resp_local_1", input_tokens=8, output_tokens=1):
    return {
        "type": "response.completed",
        "response": {
            "id": response_id,
            "usage": {
                "input_tokens": input_tokens,
                "input_tokens_details": None,
                "output_tokens": output_tokens,
                "output_tokens_details": None,
                "total_tokens": input_tokens + output_tokens,
            },
        },
    }


def text_response(text="local-ok", response_id="resp_local_1", item_id="msg_local_1"):
    return [
        ev_response_created(response_id),
        ev_message_item_added(item_id, ""),
        ev_output_text_delta(text),
        ev_assistant_message(text, item_id),
        ev_completed(response_id),
    ]


def encode_sse(events):
    chunks = []
    for event in events:
        kind = event["type"]
        chunks.append(f"event: {kind}\ndata: {json.dumps(event)}\n\n")
    return "".join(chunks).encode("utf-8")


@dataclass(frozen=True)
class CapturedRequest:
    method: str
    path: str
    headers: dict
    raw_body: bytes
    body: object

    def input_texts(self, role=None):
        if not isinstance(self.body, dict):
            return []
        texts = []
        for item in self.body.get("input", []):
            if not isinstance(item, dict) or item.get("type") != "message":
                continue
            if role is not None and item.get("role") != role:
                continue
            for span in item.get("content", []):
                if isinstance(span, dict) and span.get("type") == "input_text":
                    text = span.get("text")
                    if isinstance(text, str):
                        texts.append(text)
        return texts

    def function_call_outputs(self):
        if not isinstance(self.body, dict):
            return {}
        outputs = {}
        for item in self.body.get("input", []):
            if isinstance(item, dict) and item.get("type") == "function_call_output":
                call_id = item.get("call_id")
                output = item.get("output")
                if isinstance(call_id, str) and isinstance(output, str):
                    outputs[call_id] = output
        return outputs


def _read_request_body(handler):
    transfer_encoding = handler.headers.get("Transfer-Encoding", "").lower()
    if "chunked" in transfer_encoding:
        chunks = []
        while True:
            line = handler.rfile.readline()
            if not line:
                break
            size = int(line.split(b";", 1)[0].strip(), 16)
            if size == 0:
                while handler.rfile.readline() not in (b"", b"\r\n", b"\n"):
                    pass
                break
            chunks.append(handler.rfile.read(size))
            handler.rfile.read(2)
        raw = b"".join(chunks)
    else:
        length = int(handler.headers.get("Content-Length", "0"))
        raw = handler.rfile.read(length) if length > 0 else b""

    encoding = handler.headers.get("Content-Encoding", "").lower()
    if "zstd" in encoding:
        if _zstd is None:
            raise RuntimeError("zstd request body received but compression.zstd is unavailable")
        raw = _zstd.decompress(raw)
    elif "gzip" in encoding:
        raw = gzip.decompress(raw)
    return raw


class ResponsesServer:
    """Local loopback HTTP server implementing the OpenAI Responses SSE endpoint."""

    def __init__(self, responder=None, default_text="local-ok"):
        self._responder = responder
        self._default_text = default_text
        self._lock = threading.Lock()
        self._queue = []
        self._requests = []
        self._unexpected = []
        self._counter = 0
        self._httpd = None
        self._thread = None

    @property
    def port(self):
        if self._httpd is None:
            raise RuntimeError("ResponsesServer is not running")
        return self._httpd.server_port

    @property
    def url(self):
        return f"http://127.0.0.1:{self.port}"

    @property
    def base_url(self):
        return f"{self.url}/v1"

    @property
    def requests(self):
        with self._lock:
            return list(self._requests)

    @property
    def unexpected_requests(self):
        with self._lock:
            return list(self._unexpected)

    def queue_response(self, events):
        with self._lock:
            self._queue.append(list(events))

    def queue_text(self, text):
        with self._lock:
            self._counter += 1
            n = self._counter
            self._queue.append(text_response(text, response_id=f"resp_local_{n}", item_id=f"msg_local_{n}"))

    def clear_requests(self):
        with self._lock:
            self._requests.clear()
            self._unexpected.clear()

    def _next_events(self, captured):
        with self._lock:
            if self._queue:
                return self._queue.pop(0)
            self._counter += 1
            n = self._counter
        if self._responder is not None:
            return self._responder(captured)
        return text_response(self._default_text, response_id=f"resp_local_{n}", item_id=f"msg_local_{n}")

    def _record_and_respond(self, handler, method):
        raw = _read_request_body(handler)
        try:
            body = json.loads(raw.decode("utf-8")) if raw else None
        except (UnicodeDecodeError, json.JSONDecodeError):
            body = None
        headers = {k.lower(): v for k, v in handler.headers.items()}
        captured = CapturedRequest(
            method=method,
            path=handler.path,
            headers=headers,
            raw_body=raw,
            body=body,
        )
        path_only = handler.path.split("?", 1)[0]
        if method != "POST" or not path_only.endswith("/responses"):
            with self._lock:
                self._unexpected.append(captured)
            payload = json.dumps({"error": {"message": f"unexpected {method} {handler.path}"}}).encode("utf-8")
            handler.send_response(404)
            handler.send_header("Content-Type", "application/json")
            handler.send_header("Content-Length", str(len(payload)))
            handler.end_headers()
            handler.wfile.write(payload)
            return

        with self._lock:
            self._requests.append(captured)
        sse_bytes = encode_sse(self._next_events(captured))
        handler.send_response(200)
        handler.send_header("Content-Type", "text/event-stream")
        handler.send_header("Cache-Control", "no-cache")
        handler.send_header("Content-Length", str(len(sse_bytes)))
        handler.end_headers()
        handler.wfile.write(sse_bytes)

    def start(self):
        server = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def do_POST(self):
                server._record_and_respond(self, "POST")

            def do_GET(self):
                server._record_and_respond(self, "GET")

            def do_PUT(self):
                server._record_and_respond(self, "PUT")

            def do_DELETE(self):
                server._record_and_respond(self, "DELETE")

        self._httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._httpd.serve_forever, daemon=True)
        self._thread.start()
        return self

    def close(self):
        if self._httpd is not None:
            self._httpd.shutdown()
            self._httpd.server_close()
            self._httpd = None
        if self._thread is not None:
            self._thread.join(timeout=5)
            self._thread = None

    def __enter__(self):
        return self.start()

    def __exit__(self, exc_type, exc, tb):
        self.close()


class CodexFixture:
    """Disposable isolated Codex environment wired only to a local fake Responses endpoint."""

    def __init__(
        self,
        responder=None,
        default_text="local-ok",
        model=DEFAULT_MODEL,
        extra_config="",
    ):
        self._responder = responder
        self._default_text = default_text
        self.model = model
        self._extra_config = extra_config
        self._tmpdir = None
        self.server = None
        self.root = None
        self.home = None
        self.tmp = None
        self.codex_home = None
        self.project = None
        self.env = None

    def _render_config(self):
        lines = [
            f"model = {json.dumps(self.model)}",
            'model_provider = "local"',
            'approval_policy = "never"',
            "check_for_update_on_startup = false",
            'cli_auth_credentials_store = "ephemeral"',
            'mcp_oauth_credentials_store = "file"',
            f"chatgpt_base_url = {json.dumps(self.server.url + '/backend-api/')}",
            "",
            "[features]",
            "plugins = false",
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
            "[model_providers.local]",
            'name = "Local Fake Responses"',
            f"base_url = {json.dumps(self.server.base_url)}",
            'wire_api = "responses"',
            "requires_openai_auth = false",
            "supports_websockets = false",
            "request_max_retries = 0",
            "stream_max_retries = 0",
        ]
        if self._extra_config:
            lines.extend(["", self._extra_config.strip()])
        return "\n".join(lines) + "\n"

    def start(self):
        self._tmpdir = tempfile.TemporaryDirectory(prefix="harnctl-codex-")
        self.root = Path(self._tmpdir.name).resolve()
        self.home = self.root / "home"
        self.tmp = self.root / "tmp"
        self.codex_home = self.root / "codex"
        self.project = self.root / "project"
        xdg = self.root / "xdg"
        xdg_config = xdg / "config"
        xdg_cache = xdg / "cache"
        xdg_data = xdg / "data"
        xdg_state = xdg / "state"
        for directory in (
            self.home,
            self.tmp,
            self.codex_home,
            self.project,
            xdg_config,
            xdg_cache,
            xdg_data,
            xdg_state,
        ):
            directory.mkdir(parents=True, exist_ok=True)

        self.server = ResponsesServer(responder=self._responder, default_text=self._default_text).start()
        (self.codex_home / "config.toml").write_text(self._render_config(), encoding="utf-8")
        self.env = {
            "PATH": os.environ["PATH"],
            "HOME": str(self.home),
            "TMPDIR": str(self.tmp),
            "CODEX_HOME": str(self.codex_home),
            "CODEX_SQLITE_HOME": str(self.codex_home),
            "XDG_CONFIG_HOME": str(xdg_config),
            "XDG_CACHE_HOME": str(xdg_cache),
            "XDG_DATA_HOME": str(xdg_data),
            "XDG_STATE_HOME": str(xdg_state),
            "HTTP_PROXY": "http://127.0.0.1:1",
            "HTTPS_PROXY": "http://127.0.0.1:1",
            "ALL_PROXY": "http://127.0.0.1:1",
            "NO_PROXY": "127.0.0.1,localhost",
            "http_proxy": "http://127.0.0.1:1",
            "https_proxy": "http://127.0.0.1:1",
            "all_proxy": "http://127.0.0.1:1",
            "no_proxy": "127.0.0.1,localhost",
            "TOKIO_WORKER_THREADS": "2",
            "NO_COLOR": "1",
        }
        return self

    def close(self):
        if self.server is not None:
            self.server.close()
            self.server = None
        if self._tmpdir is not None:
            self._tmpdir.cleanup()
            self._tmpdir = None

    def __enter__(self):
        return self.start()

    def __exit__(self, exc_type, exc, tb):
        self.close()

    def run_cmd(self, argv, cwd=None, timeout=30, input_text=None):
        return subprocess.run(
            argv,
            cwd=cwd or self.project,
            env=self.env,
            stdin=subprocess.DEVNULL if input_text is None else None,
            input=input_text,
            capture_output=True,
            timeout=timeout,
            text=True,
        )

    def run(self, *args, cwd=None, timeout=30, input_text=None):
        return self.run_cmd(["codex", *args], cwd=cwd, timeout=timeout, input_text=input_text)

    def exec(
        self,
        prompt,
        *extra_args,
        json_output=False,
        ephemeral=True,
        skip_git_repo_check=True,
        strict_config=True,
        sandbox="read-only",
        cwd=None,
        timeout=30,
    ):
        args = ["exec"]
        if strict_config:
            args.append("--strict-config")
        if skip_git_repo_check:
            args.append("--skip-git-repo-check")
        if ephemeral:
            args.append("--ephemeral")
        if sandbox:
            args.extend(["--sandbox", sandbox])
        if json_output:
            args.append("--json")
        args.extend(extra_args)
        args.append(prompt)
        return self.run(*args, cwd=cwd, timeout=timeout)


def validate():
    with CodexFixture(default_text="local-codex-ok") as fx:
        version = fx.run("--version")
        assert version.returncode == 0, (version.returncode, version.stderr, version.stdout)
        assert REVISION in version.stdout, version.stdout

        # 1. Plain `codex exec` with last-message capture and strict config validation.
        last_message = fx.root / "last-message.txt"
        probe_plain = "codex-fixture-plain-probe"
        plain = fx.exec(probe_plain, "-o", str(last_message))
        assert plain.returncode == 0, (plain.returncode, plain.stderr, plain.stdout)
        assert last_message.read_text(encoding="utf-8").strip() == "local-codex-ok"
        assert "local-codex-ok" in plain.stdout, plain.stdout
        assert not fx.server.unexpected_requests, fx.server.unexpected_requests
        assert len(fx.server.requests) == 1, len(fx.server.requests)

        req1 = fx.server.requests[0]
        assert req1.method == "POST" and req1.path == "/v1/responses", (req1.method, req1.path)
        assert req1.headers.get("host") == f"127.0.0.1:{fx.server.port}", req1.headers
        assert req1.headers.get("originator") == "codex_exec", req1.headers
        assert isinstance(req1.body, dict) and req1.body.get("model") == DEFAULT_MODEL, req1.body
        assert req1.body.get("stream") is True, req1.body
        assert any(probe_plain in text for text in req1.input_texts(role="user")), req1.input_texts()
        assert "authorization" not in req1.headers, req1.headers
        assert not (fx.codex_home / "auth.json").exists()
        assert not (fx.codex_home / ".tmp" / "plugins.sync.lock").exists()

        # 2. Structured `codex exec --json` with a queued custom response.
        fx.server.queue_text("local-codex-json-ok")
        probe_json = "codex-fixture-json-probe"
        structured = fx.exec(probe_json, json_output=True)
        assert structured.returncode == 0, (structured.returncode, structured.stderr, structured.stdout)
        events = [json.loads(line) for line in structured.stdout.splitlines() if line.strip()]
        event_types = [event.get("type") for event in events]
        assert "thread.started" in event_types and "turn.completed" in event_types, event_types
        agent_messages = [
            event["item"]["text"]
            for event in events
            if event.get("type") == "item.completed"
            and isinstance(event.get("item"), dict)
            and event["item"].get("type") == "agent_message"
        ]
        assert agent_messages == ["local-codex-json-ok"], (agent_messages, events)
        assert not fx.server.unexpected_requests, fx.server.unexpected_requests
        assert len(fx.server.requests) == 2, len(fx.server.requests)

        req2 = fx.server.requests[1]
        assert any(probe_json in text for text in req2.input_texts(role="user")), req2.input_texts()
        assert "authorization" not in req2.headers, req2.headers
        assert not (fx.codex_home / "auth.json").exists()

    print(f"Codex {REVISION} isolated fixture verified (2 local Responses exec roundtrips, 0 unexpected requests).")


if __name__ == "__main__":
    sys.dont_write_bytecode = True
    validate()
