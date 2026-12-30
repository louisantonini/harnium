"""Shared PTY, loopback Messages server helpers for Claude verification."""

from contextlib import contextmanager
import errno
import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import select
import struct
import subprocess
import sys
import termios
import threading
import time

from verification.fixtures.claude.fixture import binary, is_title_request
from verification.fixtures.claude.process_fixture import cleanup_process_tree, descendants_of

REVISION = os.environ["HARNCTL_TARGET_REVISION"]
TRACE_ARG = Path(sys.argv[2]).resolve(strict=True) if len(sys.argv) > 2 else None
HARNCTL_RAW = [str(binary), "claude"]
READY_TIMEOUT_S = 20.0


def harnctl_with_trace(trace_path: Path) -> list[str]:
    return [str(binary), "claude", f"--trace={trace_path}"]


class LoopbackMessagesServer:
    """Loopback Anthropic Messages SSE server supporting held and ordinary turns."""

    def __init__(self):
        self.lock = threading.Lock()
        self.requests: list[dict] = []
        self.turn_entered = threading.Event()
        self.turn_release = threading.Event()
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def _event(self, kind: str, **fields) -> None:
                data = json.dumps({"type": kind, **fields})
                self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())
                self.wfile.flush()

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length) if length else b"{}"
                path = self.path.split("?")[0]
                if path == "/v1/messages/count_tokens":
                    resp = json.dumps({"input_tokens": 10}).encode()
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(resp)))
                    self.end_headers()
                    self.wfile.write(resp)
                    return
                if path != "/v1/messages":
                    self.send_response(404)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return

                body = json.loads(raw)
                title = is_title_request(body)
                if not title:
                    with outer.lock:
                        outer.requests.append(body)
                messages_json = json.dumps(body.get("messages", []))
                is_hold = "lifetime-hold-turn" in messages_json and "ordinary-after-loss" not in messages_json
                if is_hold and not title:
                    outer.turn_entered.set()
                    if not outer.turn_release.wait(timeout=15.0):
                        return

                try:
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Cache-Control", "no-cache")
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self._event(
                        "message_start",
                        message=dict(
                            id=f"msg_life_{len(outer.requests)}",
                            type="message",
                            role="assistant",
                            model=body.get("model", "claude-test"),
                            content=[],
                            usage=dict(input_tokens=8, output_tokens=0),
                        ),
                    )
                    self._event("content_block_start", index=0, content_block=dict(type="text", text=""))
                    self._event("content_block_delta", index=0, delta=dict(type="text_delta", text='{"title":"Test"}' if title else "local-ok"))
                    self._event("content_block_stop", index=0)
                    self._event(
                        "message_delta",
                        delta=dict(stop_reason="end_turn", stop_sequence=None),
                        usage=dict(output_tokens=1),
                    )
                    self._event("message_stop")
                except (BrokenPipeError, ConnectionResetError, OSError):
                    pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    @property
    def base_url(self) -> str:
        return f"http://127.0.0.1:{self.server.server_port}"

    def snapshot_len(self) -> int:
        with self.lock:
            return len(self.requests)

    def since(self, idx: int) -> list[dict]:
        with self.lock:
            return list(self.requests[idx:])

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self.turn_release.set()
        self.server.shutdown()
        self.server.server_close()


_probe_cid = 90_000


def launch_pty(cwd: Path, env: dict, cmd: list[str] | None = None):
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
    if cmd is not None:
        args = list(cmd)
    else:
        args = [*HARNCTL_RAW, "cli", "launch"]
        args.extend(["--", "--permission-mode", "acceptEdits"])

    def attach() -> None:
        os.setsid()
        fcntl.ioctl(slave, termios.TIOCSCTTY, 0)

    proc = subprocess.Popen(
        args,
        cwd=cwd,
        env=env,
        stdin=slave,
        stdout=slave,
        stderr=slave,
        preexec_fn=attach,
    )
    os.close(slave)
    output = bytearray()
    output_lock = threading.Lock()
    stop_drain = threading.Event()

    def drain_loop() -> None:
        while not stop_drain.is_set():
            try:
                ready = select.select([master], [], [], 0.05)[0]
            except OSError:
                break
            if not ready:
                continue
            try:
                chunk = os.read(master, 8192)
            except OSError as exc:
                if exc.errno in (errno.EIO, errno.EBADF):
                    break
                raise
            if not chunk:
                break
            if b"\x1b[6n" in chunk:
                try:
                    os.write(master, b"\x1b[1;1R")
                except OSError:
                    pass
            with output_lock:
                output.extend(chunk)
                if len(output) > 131072:
                    del output[:-65536]

    drainer = threading.Thread(target=drain_loop, daemon=True)
    drainer.start()
    return proc, master, output, output_lock, stop_drain, drainer


def wait_ready(proc, master: int, output: bytearray, output_lock: threading.Lock,
               ) -> None:
    deadline = time.monotonic() + READY_TIMEOUT_S
    prompt_marker = "❯".encode("utf-8")
    while time.monotonic() < deadline:
        assert proc.poll() is None, f"claude exited early: {proc.returncode}"
        with output_lock:
            has_prompt = prompt_marker in output
        if has_prompt:
            return
        time.sleep(0.05)
    raise TimeoutError("target did not become ready")


@contextmanager
def managed_tui(cwd: Path, env: dict, cmd: list[str] | None = None):
    proc, master, output, output_lock, stop_drain, drainer = launch_pty(cwd, env, cmd=cmd)
    tracked: list[dict] = []
    master_open = True
    try:
        wait_ready(proc, master, output, output_lock)
        tracked = descendants_of(proc.pid, include_identity=True)

        def close_master() -> None:
            nonlocal master_open
            if master_open:
                stop_drain.set()
                drainer.join(timeout=2)
                os.close(master)
                master_open = False

        yield proc, master, tracked, close_master
    finally:
        stop_drain.set()
        drainer.join(timeout=2)
        if master_open:
            os.close(master)
        cleanup_process_tree(proc, tracked)
