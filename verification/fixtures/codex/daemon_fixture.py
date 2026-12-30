"""Owned local App Server with a pinned CLI and offline Responses endpoint."""
import base64
from contextlib import contextmanager, closing
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import time

from verification.fixtures.codex.codex_fixture import CodexFixture
from verification.fixtures.codex.ws_fixture import WsJsonTransport


class LocalDaemonWs(WsJsonTransport):
    """Minimal RFC6455 client over AF_UNIX to seed ephemeral threads on our isolated test daemon."""

    def __init__(self, sock_path: Path):
        self._sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._sock.settimeout(5.0)
        self._sock.connect(str(sock_path))
        key = base64.b64encode(os.urandom(16)).decode("ascii")
        req = (
            "GET / HTTP/1.1\r\n"
            "Host: localhost\r\n"
            "Upgrade: websocket\r\n"
            "Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\n"
            "Sec-WebSocket-Version: 13\r\n\r\n"
        )
        self._sock.sendall(req.encode("ascii"))
        resp = b""
        while b"\r\n\r\n" not in resp:
            chunk = self._sock.recv(4096)
            if not chunk:
                raise RuntimeError("EOF during WS handshake")
            resp += chunk
        if not resp.startswith(b"HTTP/1.1 101"):
            raise RuntimeError(f"WS handshake failed: {resp[:120]!r}")
        self._next_id = 1
        self.call("initialize", {"clientInfo": {"name": "codex-daemon-test", "version": "0.1.0"}})
        self.notify("initialized")

    def notify(self, method: str, params=None):
        msg = {"method": method}
        if params is not None:
            msg["params"] = params
        self._send(msg)

    def call(self, method: str, params=None) -> dict:
        req_id = self._next_id
        self._next_id += 1
        msg = {"id": req_id, "method": method}
        if params is not None:
            msg["params"] = params
        self._send(msg)
        while True:
            reply = self._recv()
            if reply.get("id") == req_id:
                if "error" in reply:
                    raise RuntimeError(f"RPC error on {method}: {reply['error']}")
                return reply["result"]

    def close(self):
        self._sock.close()


class Daemon:
    def __init__(self, fixture, socket_path, client):
        self.fx = fixture
        self.socket = socket_path
        self.client = client

    def cli(self, command, *args):
        trace = [f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else []
        proc = self.fx.run_cmd([Path(sys.argv[1]).resolve(), "codex", *trace, "app-server",
                                *command.split(), "--socket", self.socket, *args])
        assert proc.returncode == 0, proc.stderr
        return json.loads(proc.stdout)["result"]

    def thread(self):
        return self.client.call("thread/start", {"cwd": str(self.fx.project)})["thread"]["id"]

    def turn(self, thread, text, *args):
        self.fx.server.clear_requests()
        self.cli("turn start", "--thread", thread, *args, "--", text)
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            state = self.client.call("thread/read", {"threadId": thread, "includeTurns": False})
            if state["thread"]["status"]["type"] == "idle" and self.fx.server.requests:
                request, = self.fx.server.requests
                assert text in request.input_texts(role="user")
                return json.dumps(request.body["input"])
            time.sleep(.05)
        raise AssertionError("turn did not finish on the local endpoint")


@contextmanager
def isolated_daemon():
    with CodexFixture() as fx:
        with (fx.codex_home / "config.toml").open("a") as config:
            config.write(f'\n[projects.{json.dumps(str(fx.project))}]\ntrust_level = "trusted"\n')
        with running_daemon(fx) as daemon:
            yield daemon


@contextmanager
def running_daemon(fx, *, force_exit=False):
    sock = fx.root / f"d{time.monotonic_ns()}.sock"
    proc = subprocess.Popen(["codex", "app-server", "--listen", f"unix://{sock}"],
                            cwd=fx.project, env=fx.env, stdin=subprocess.DEVNULL,
                            stdout=subprocess.DEVNULL)
    try:
        deadline = time.monotonic() + 10
        while not sock.is_socket():
            assert proc.poll() is None and time.monotonic() < deadline, "daemon did not start"
            time.sleep(.05)
        with closing(LocalDaemonWs(sock)) as client:
            yield Daemon(fx, sock, client)
    finally:
        if force_exit:
            proc.kill()
        else:
            proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
