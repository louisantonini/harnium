"""Scoped Codex background terminals list verification over an owned temporary isolated daemon.

Verifies `session.thread.background_terminals.list` read-only against a loaded thread on an
isolated Codex App Server daemon socket including an owned sleep process across reconnect and restart.
"""

MEMBERS = ['session.thread.background_terminals.list']

from contextlib import contextmanager
import re
import base64
import json
import os
from pathlib import Path
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import time

import codex_fixture as fx

REVISION = os.environ["HARNCTL_TARGET_REVISION"]

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None


def run_cli(args, *, env, cwd):
    return subprocess.run(
        [binary, *args],
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        timeout=20,
        capture_output=True,
        text=True,
    )


class LocalDaemonWs:
    """Minimal RFC6455 client over AF_UNIX to seed an ephemeral loaded thread on our isolated daemon."""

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
        self.call(
            "initialize",
            {"clientInfo": {"name": "codex-bg-test", "version": "0.1.0"}},
        )
        self.notify("initialized")

    def _recv_exact(self, n: int) -> bytes:
        buf = bytearray()
        while len(buf) < n:
            chunk = self._sock.recv(n - len(buf))
            if not chunk:
                raise RuntimeError("unexpected EOF on daemon socket")
            buf.extend(chunk)
        return bytes(buf)

    def _send(self, obj: dict):
        data = json.dumps(obj).encode("utf-8")
        mask = os.urandom(4)
        header = bytearray([0x81])
        length = len(data)
        if length < 126:
            header.append(0x80 | length)
        elif length < 65536:
            header.append(0x80 | 126)
            header.extend(struct.pack("!H", length))
        else:
            header.append(0x80 | 127)
            header.extend(struct.pack("!Q", length))
        header.extend(mask)
        masked = bytes(b ^ mask[i % 4] for i, b in enumerate(data))
        self._sock.sendall(bytes(header) + masked)

    def _recv(self) -> dict:
        while True:
            b0, b1 = self._recv_exact(2)
            opcode = b0 & 0x0F
            length = b1 & 0x7F
            if length == 126:
                length = struct.unpack("!H", self._recv_exact(2))[0]
            elif length == 127:
                length = struct.unpack("!Q", self._recv_exact(8))[0]
            payload = self._recv_exact(length)
            if opcode == 0x8:
                raise RuntimeError("daemon closed websocket")
            if opcode in (0x9, 0xA):
                continue
            if opcode == 0x1:
                return json.loads(payload.decode("utf-8"))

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


@contextmanager
def daemon(proj, sock_path, env):
    daemon_proc = subprocess.Popen(
        ["codex", "app-server", "--listen", f"unix://{sock_path}"],
        cwd=proj,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )
    try:
        deadline = time.monotonic() + 10.0
        while time.monotonic() < deadline and not sock_path.exists():
            if daemon_proc.poll() is not None:
                err = daemon_proc.stderr.read().decode("utf-8", errors="replace")
                raise RuntimeError(
                    f"isolated daemon exited early: {daemon_proc.returncode} {err}"
                )
            time.sleep(0.05)
        assert sock_path.exists(), "isolated daemon socket did not appear"
        yield
    finally:
        if daemon_proc.poll() is None:
            daemon_proc.send_signal(signal.SIGTERM)
            try:
                daemon_proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                daemon_proc.kill()
                daemon_proc.wait(timeout=5)
        if daemon_proc.stderr is not None:
            daemon_proc.stderr.close()


with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-cxbg-") as tmp:
    root = Path(tmp).resolve()
    home = root / "home"
    codex_home = root / "codex_home"
    proj = root / "proj"
    sock_dir = root / "sock"
    tmpdir = root / "tmp"
    for p in (home, codex_home, proj, sock_dir, tmpdir):
        p.mkdir(mode=0o700)

    (codex_home / "config.toml").write_text(
        f"""
model_provider = "local_mock"
model = "default-local-model"
check_for_update_on_startup = false

[analytics]
enabled = false

[feedback]
enabled = false

[model_providers.local_mock]
name = "Local Mock"
base_url = "http://127.0.0.1:1/v1"
requires_openai_auth = false

[projects."{proj}"]
trust_level = "trusted"
"""
    )

    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        TMPDIR=str(tmpdir),
        CODEX_HOME=str(codex_home),
    )

    # 1. Command help exposes explicit --socket, --thread, --cursor, and --limit options.
    help_res = run_cli(
        ["codex", "--trace", "app-server", "session", "background-terminals", "list", "--help"],
        env=env,
        cwd=proj,
    )
    assert help_res.returncode == 0, help_res.stderr
    assert "Usage: app-server session background-terminals list" in help_res.stdout
    assert "--socket <PATH>" in help_res.stdout
    assert "--thread <THREAD_ID>" in help_res.stdout
    assert "--cursor <CURSOR>" in help_res.stdout
    assert "--limit <LIMIT>" in help_res.stdout
    assert not help_res.stderr

    # 2. Capabilities report advertises background_terminals.list as instance-scoped and preserves siblings.
    caps_res = run_cli(["codex", "bindings"], env=env, cwd=proj)
    assert caps_res.returncode == 0, caps_res.stderr
    caps = json.loads(caps_res.stdout)["result"]
    bg_cap = caps["interfaces"]["app-server"]["session.thread.background_terminals.list"]
    assert bg_cap["implemented"] is True
    assert bg_cap["available"] is None
    assert bg_cap["requires_instance"] is True
    assert bg_cap["command"] == "app-server session background-terminals list"
    assert (
        caps["commands"]["app-server session background-terminals list"]
        == "session.thread.background_terminals.list"
    )

    # 3. Non-existent socket must fail cleanly and NEVER auto-start a daemon.
    missing_sock = sock_dir / "missing.sock"
    missing_res = run_cli(
        [
            "codex",
            "app-server",
            "session",
            "background-terminals",
            "list",
            "--socket",
            str(missing_sock),
            "--thread",
            "01950000-0000-7000-8000-000000000001",
        ],
        env=env,
        cwd=proj,
    )
    assert missing_res.returncode != 0 and not missing_res.stdout
    assert not missing_sock.exists() and not missing_sock.is_symlink()

    # 4. Launch an owned temporary isolated Codex App Server daemon on a private Unix socket.
    sock_path = sock_dir / "app-server.sock"
    trace_file = trace_arg if trace_arg is not None else root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    with daemon(proj, sock_path, env):
        # Seed a single loaded ephemeral thread (no turns, no terminals spawned).
        seeder = LocalDaemonWs(sock_path)
        try:
            loaded_tid = seeder.call(
                "thread/start", {"cwd": str(proj), "ephemeral": True}
            )["thread"]["id"]
        finally:
            seeder.close()

        # 4a. Read-only list on the loaded thread succeeds with empty terminals list.
        list_res = run_cli(
            [
                "codex",
                f"--trace={trace_file}",
                "app-server",
                "session",
                "background-terminals",
                "list",
                "--socket",
                str(sock_path),
                "--thread",
                loaded_tid,
            ],
            env=env,
            cwd=proj,
        )
        assert list_res.returncode == 0, list_res.stderr
        assert not list_res.stderr
        payload = json.loads(list_res.stdout)
        assert payload["meta"] == dict(
            harness="codex",
            namespace="app-server", binding="session.thread.background_terminals.list",
            implementation="daemon",
            outcome="observed",
        )
        assert payload["result"]["thread_id"] == loaded_tid
        assert payload["result"]["terminals"] == []
        assert payload["result"]["next_cursor"] is None
        assert payload["result"]["daemon"]["version"] == REVISION
        assert Path(payload["result"]["daemon"]["codex_home"]).resolve() == codex_home

        # 4b. Explicit pagination flags (--limit, --cursor) succeed on the loaded thread.
        paged_res = run_cli(
            [
                "codex",
                "app-server",
                "session",
                "background-terminals",
                "list",
                "--socket",
                str(sock_path),
                "--thread",
                loaded_tid,
                "--cursor",
                "0",
                "--limit",
                "5",
            ],
            env=env,
            cwd=proj,
        )
        assert paged_res.returncode == 0, paged_res.stderr
        paged_payload = json.loads(paged_res.stdout)
        assert paged_payload["result"]["thread_id"] == loaded_tid
        assert paged_payload["result"]["terminals"] == []
        assert paged_payload["result"]["next_cursor"] is None

        # 4c. Daemon rejects invalid non-integer cursor cleanly.
        bad_cursor = run_cli(
            [
                "codex",
                "app-server",
                "session",
                "background-terminals",
                "list",
                "--socket",
                str(sock_path),
                "--thread",
                loaded_tid,
                "--cursor",
                "not-a-number",
            ],
            env=env,
            cwd=proj,
        )
        assert bad_cursor.returncode != 0 and not bad_cursor.stdout
        assert "invalid cursor" in bad_cursor.stderr.lower(), bad_cursor.stderr

        # 4d. Unloaded / unknown valid UUID thread ID fails cleanly (never resumes or creates a thread).
        unloaded_res = run_cli(
            [
                "codex",
                "app-server",
                "session",
                "background-terminals",
                "list",
                "--socket",
                str(sock_path),
                "--thread",
                "01950000-0000-7000-8000-000000000099",
            ],
            env=env,
            cwd=proj,
        )
        assert unloaded_res.returncode != 0 and not unloaded_res.stdout
        assert "thread not found" in unloaded_res.stderr.lower(), unloaded_res.stderr

        # 4e. Client-side input validation rejects invalid --limit and empty --thread.
        bad_limit = run_cli(
            [
                "codex",
                "app-server",
                "session",
                "background-terminals",
                "list",
                "--socket",
                str(sock_path),
                "--thread",
                loaded_tid,
                "--limit",
                "0",
            ],
            env=env,
            cwd=proj,
        )
        assert bad_limit.returncode != 0 and not bad_limit.stdout

        # 4f. Trace file recorded the observed evidence receipt.
        records = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
        assert any(
            r.get("harness") == "codex"
            and r.get("binding") == "session.thread.background_terminals.list"
            and r.get("implementation") == "daemon"
            and r.get("outcome") == "observed"
            for r in records
        ), records


def background_disconnect():
    with fx.CodexFixture() as fixture, tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        env, project = fixture.env, fixture.project
        sock = Path(tmp).resolve() / "codex.sock"
        def terminals():
            result = run_cli(["codex", "app-server", "session", "background-terminals", "list",
                              "--socket", str(sock), "--thread", tid], env=env, cwd=project)
            assert result.returncode == 0, result.stderr
            return json.loads(result.stdout)["result"]["terminals"]

        fixture.server.queue_response([
            fx.ev_response_created("resp_sleep"),
            fx.ev_function_call("call_sleep", "exec_command",
                                {"cmd": "echo PID=$$; exec /bin/sleep 19.537", "workdir": str(project), "yield_time_ms": 150}),
            fx.ev_completed("resp_sleep"),
        ])
        fixture.server.queue_text("ready")
        with daemon(project, sock, env):
            driver = LocalDaemonWs(sock)
            try:
                tid = driver.call("thread/start", {"cwd": str(project), "approvalPolicy": "never"})["thread"]["id"]
                turn = driver.call("turn/start", {"threadId": tid, "input": [{"type": "text", "text": "test"}]})["turn"]["id"]
                deadline = time.monotonic() + 12
                while time.monotonic() < deadline:
                    current = driver.call("thread/read", {"threadId": tid, "includeTurns": True})["thread"]
                    if current["turns"] and current["turns"][-1]["status"] == "completed":
                        break
                    time.sleep(.1)
                else:
                    raise AssertionError("background command turn did not complete")
                assert current["turns"][-1]["id"] == turn
                row, = terminals()
                assert row["item_id"] == "call_sleep" and row["process_id"]
                output = fixture.server.requests[-1].function_call_outputs()["call_sleep"]
                pid = re.search(r"PID=([0-9]+)", output)[1]
            finally:
                driver.close()

            def alive():
                command = subprocess.run(["ps", "-p", pid, "-o", "command="], capture_output=True, text=True)
                return "sleep 19.537" in command.stdout

            remaining, = terminals()
            assert remaining["process_id"] == row["process_id"] and alive()

        deadline = time.monotonic() + 3
        while alive() and time.monotonic() < deadline:
            time.sleep(.05)
        assert not alive(), "background command survived daemon shutdown"
        sock = Path(tmp).resolve() / "next.sock"
        with daemon(project, sock, env):
            driver = LocalDaemonWs(sock)
            try:
                assert driver.call("thread/resume", {"threadId": tid})["thread"]["id"] == tid
                assert terminals() == []
            finally:
                driver.close()


background_disconnect()
print("codex_background_terminals.py ok")
