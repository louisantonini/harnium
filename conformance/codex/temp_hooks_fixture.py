"""Reusable isolated fixture and helpers for temporary Codex hook verification."""
import base64
import fcntl
import json
import os
from pathlib import Path
import pty
import re
import secrets
import select
import shlex
import signal
import socket
import struct
import subprocess
import sys
import termios
import threading
import time
import tomllib

from codex_fixture import CodexFixture, DEFAULT_MODEL, text_response
from daemon_fixture import running_daemon

ANSI_RE = re.compile(rb"\x1b\[[0-9;?]*[a-zA-Z]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)")


def snapshot_tree(root: Path) -> dict[Path, bytes | None]:
    """Capture a recursive snapshot of relative paths and file contents under root."""
    state: dict[Path, bytes | None] = {}
    for entry in sorted(root.rglob("*")):
        rel = entry.relative_to(root)
        state[rel] = entry.read_bytes() if entry.is_file() else None
    return state


def assert_tree_unchanged(root: Path, baseline: dict[Path, bytes | None], label: str) -> None:
    """Assert that a directory tree matches its baseline snapshot byte-for-byte."""
    current = snapshot_tree(root)
    assert current == baseline, f"{label} changed: before={sorted(baseline)}, after={sorted(current)}"


def read_jsonl(path: Path) -> list[dict]:
    """Read newline-delimited JSON objects from path if it exists."""
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]


def rollout_files(codex_home: Path) -> dict[Path, bytes]:
    """Collect any persisted session rollout files under codex_home."""
    files: dict[Path, bytes] = {}
    for sub in ("sessions", "archived_sessions"):
        directory = codex_home / sub
        if directory.exists():
            for path in directory.rglob("*"):
                if path.is_file():
                    files[path.relative_to(codex_home)] = path.read_bytes()
    return files


def make_marker_hook(
    directory: Path,
    name: str,
    event_name: str,
    marker_prefix: str,
    *,
    expected_cwd: Path | None = None,
) -> tuple[Path, str, Path, str]:
    """Create a disposable Python command hook that logs invocations and injects additionalContext."""
    marker = f"{marker_prefix}_{secrets.token_hex(6)}"
    script = directory / f"{name}.py"
    log_path = directory / f"{name}.jsonl"
    cwd_check = (
        f"assert Path(event['cwd']).resolve() == Path({json.dumps(str(expected_cwd))}).resolve(), event\n"
        if expected_cwd is not None
        else ""
    )
    script.write_text(
        f"""#!/usr/bin/env python3
import json
from pathlib import Path
import sys

event = json.load(sys.stdin)
assert event["hook_event_name"] == {json.dumps(event_name)}, event
{cwd_check}with Path({json.dumps(str(log_path))}).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(event) + "\\n")
print(json.dumps({{
    "hookSpecificOutput": {{
        "hookEventName": {json.dumps(event_name)},
        "additionalContext": {json.dumps(marker)},
    }}
}}))
""",
        encoding="utf-8",
    )
    script.chmod(0o700)
    command = shlex.join([sys.executable, str(script)])
    return script, command, log_path, marker


def assert_markers_in_request(req, *, present=(), absent=()) -> None:
    """Verify required markers appear in developer input_text and absent markers appear nowhere."""
    dev_blob = "\n".join(req.input_texts(role="developer"))
    full_blob = json.dumps(req.body)
    for marker in present:
        assert marker in dev_blob, f"Expected marker {marker!r} in developer input_text; got {dev_blob!r}"
    for marker in absent:
        assert marker not in full_blob, f"Unexpected marker {marker!r} leaked into request: {full_blob!r}"


class TempHooksFixture:
    """Isolated Codex environment with two trusted disposable projects, loopback HTTP, and baseline snapshots."""

    def __init__(self, responder=None, default_text="local-temp-hook-ok", model=DEFAULT_MODEL):
        self.fx = CodexFixture(responder=responder, default_text=default_text, model=model)
        self.proj_a: Path | None = None
        self.proj_b: Path | None = None
        self.hook_dir: Path | None = None
        self.config_path: Path | None = None
        self.baseline_config_bytes: bytes | None = None
        self.baseline_proj_a: dict[Path, bytes | None] | None = None
        self.baseline_proj_b: dict[Path, bytes | None] | None = None
        self.pty_env: dict[str, str] | None = None

    @property
    def root(self) -> Path:
        return self.fx.root

    @property
    def codex_home(self) -> Path:
        return self.fx.codex_home

    @property
    def env(self) -> dict[str, str]:
        return self.fx.env

    @property
    def server(self):
        return self.fx.server

    def start(self):
        self.fx.start()
        self.proj_a = self.fx.project
        self.proj_b = self.fx.root / "project_b"
        self.proj_b.mkdir(parents=True, exist_ok=True)
        self.hook_dir = self.fx.root / "hooks"
        self.hook_dir.mkdir(parents=True, exist_ok=True)
        self.config_path = self.fx.codex_home / "config.toml"
        with self.config_path.open("a", encoding="utf-8") as cfg:
            cfg.write(
                f'\n[projects.{json.dumps(str(self.proj_a))}]\ntrust_level = "trusted"\n'
                f'\n[projects.{json.dumps(str(self.proj_b))}]\ntrust_level = "trusted"\n'
            )
        self.baseline_config_bytes = self.config_path.read_bytes()
        self.baseline_proj_a = snapshot_tree(self.proj_a)
        self.baseline_proj_b = snapshot_tree(self.proj_b)
        self.pty_env = dict(self.fx.env, TERM="xterm-256color")
        return self

    def close(self):
        self.fx.close()

    def __enter__(self):
        return self.start()

    def __exit__(self, exc_type, exc, tb):
        self.close()

    def make_hook(self, name: str, event_name: str, marker_prefix: str, *, expected_cwd: Path | None = None):
        return make_marker_hook(
            self.hook_dir,
            name,
            event_name,
            marker_prefix,
            expected_cwd=expected_cwd,
        )

    def assert_invariants(self, *, allow_tui: bool = False) -> None:
        """Assert config.toml, project directories, auth state, and loopback HTTP invariants."""
        current_bytes = self.config_path.read_bytes()
        if not allow_tui:
            assert current_bytes == self.baseline_config_bytes, (
                f"CODEX_HOME/config.toml modified:\n{self.config_path.read_text(encoding='utf-8')}"
            )
        else:
            baseline_cfg = tomllib.loads(self.baseline_config_bytes.decode("utf-8"))
            current_cfg = tomllib.loads(current_bytes.decode("utf-8"))
            baseline_no_tui = {k: v for k, v in baseline_cfg.items() if k != "tui"}
            current_no_tui = {k: v for k, v in current_cfg.items() if k != "tui"}
            assert current_no_tui == baseline_no_tui, (
                f"CODEX_HOME/config.toml non-tui state modified:\nbefore={baseline_no_tui}\nafter={current_no_tui}"
            )
            assert current_cfg.get("hooks") == baseline_cfg.get("hooks"), (
                f"CODEX_HOME/config.toml hooks modified:\n{current_cfg.get('hooks')}"
            )
        assert_tree_unchanged(self.proj_a, self.baseline_proj_a, "proj_a")
        assert_tree_unchanged(self.proj_b, self.baseline_proj_b, "proj_b")
        assert not (self.proj_a / ".codex").exists(), "proj_a/.codex must not be created"
        assert not (self.proj_b / ".codex").exists(), "proj_b/.codex must not be created"
        assert not (self.codex_home / "auth.json").exists(), "auth.json must not be created"
        assert not self.server.unexpected_requests, f"Unexpected HTTP requests: {self.server.unexpected_requests}"

    def run_cli(self, binary: Path, args: list[str], *, cwd: Path | None = None, timeout: int = 30):
        return subprocess.run(
            [str(binary), *args],
            cwd=cwd or self.proj_a,
            env=self.env,
            stdin=subprocess.DEVNULL,
            timeout=timeout,
            capture_output=True,
            text=True,
        )

    def run_pty_launch(
        self,
        binary: Path,
        args: list[str],
        *,
        cwd: Path | None = None,
        expect_bytes: tuple[bytes, ...] = (),
        wait_for_requests: int | None = None,
        send_when_seen: tuple[bytes, bytes] | None = None,
        kill_sig: int = signal.SIGTERM,
        timeout: float = 20.0,
    ) -> tuple[str, bool, int | None]:
        """Run harnctl codex cli launch in a disposable PTY until expected output/requests appear."""
        master, slave = pty.openpty()
        try:
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
            proc = subprocess.Popen(
                [str(binary), *args],
                cwd=cwd or self.proj_a,
                env=self.pty_env,
                stdin=slave,
                stdout=slave,
                stderr=slave,
                start_new_session=True,
            )
            os.close(slave)
            slave = -1
            output = bytearray()
            trigger_at = None
            send_idx = 0
            send_seq = ()
            if send_when_seen is not None:
                payload = send_when_seen[1]
                send_seq = payload if isinstance(payload, (tuple, list)) else (payload,)
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                if select.select([master], [], [], 0.1)[0]:
                    try:
                        chunk = os.read(master, 8192)
                    except OSError:
                        break
                    if not chunk:
                        break
                    output.extend(chunk)
                    if b"\x1b[6n" in chunk:
                        os.write(master, b"\x1b[1;1R")
                elif proc.poll() is not None:
                    break
                clean_bytes = ANSI_RE.sub(b"", bytes(output))
                now = time.monotonic()
                if send_when_seen is not None and send_idx < len(send_seq):
                    if trigger_at is None and send_when_seen[0] in clean_bytes:
                        trigger_at = now
                    elif trigger_at is not None and now - trigger_at >= 0.4:
                        os.write(master, send_seq[send_idx])
                        send_idx += 1
                        trigger_at = now
                req_ok = wait_for_requests is None or len(self.server.requests) >= wait_for_requests
                bytes_ok = all(marker in clean_bytes for marker in expect_bytes)
                if req_ok and bytes_ok:
                    break
            alive = proc.poll() is None
            rc = proc.returncode
            if alive:
                try:
                    proc.send_signal(kill_sig)
                except (ProcessLookupError, PermissionError):
                    if proc.poll() is None:
                        proc.kill()
                try:
                    rc = proc.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    rc = proc.wait(timeout=3)
            clean = ANSI_RE.sub(b"", bytes(output)).decode("utf-8", errors="replace")
            return clean, alive, rc
        finally:
            if slave >= 0:
                os.close(slave)
            os.close(master)

    def daemon(self, *, force_exit: bool = False):
        """Start an isolated daemon via daemon_fixture.running_daemon."""
        return running_daemon(self.fx, force_exit=force_exit)

    def daemon_ws(self, daemon) -> "DaemonWsClient":
        """Open a DaemonWsClient wired to this fixture's loopback Responses server."""
        return DaemonWsClient(daemon.socket, server=self.server)


class GatedTextResponder:
    """ResponsesServer responder that optionally holds requests matching a prompt token on an Event."""

    def __init__(self, hold_token: str, default_text: str = "local-temp-hook-ok"):
        self.hold_token = hold_token
        self.default_text = default_text
        self.entered = threading.Event()
        self.release = threading.Event()
        self._counter = 0
        self._lock = threading.Lock()

    def __call__(self, captured):
        with self._lock:
            self._counter += 1
            n = self._counter
        if self.hold_token in json.dumps(captured.body):
            self.entered.set()
            self.release.wait(timeout=15.0)
        return text_response(self.default_text, response_id=f"resp_gated_{n}", item_id=f"msg_gated_{n}")


class DaemonWsClient:
    """Minimal AF_UNIX WebSocket JSON-RPC client capturing notifications on an existing daemon."""

    def __init__(self, sock_path: Path, *, server=None):
        self.server = server
        self._sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._sock.settimeout(10.0)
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
        self.notifications: list[dict] = []
        self.call("initialize", {"clientInfo": {"name": "temp-hooks-test", "version": "0.1.0"}})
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
            if "method" in reply and "id" not in reply:
                self.notifications.append(reply)

    def wait_for_turn_completed(self, thread_id: str, turn_id: str, timeout: float = 15.0) -> list[dict]:
        """Collect notifications until turn/completed arrives for thread_id/turn_id."""
        deadline = time.monotonic() + timeout
        while True:
            for idx, notif in enumerate(self.notifications):
                if notif.get("method") == "turn/completed":
                    params = notif.get("params") or {}
                    turn = params.get("turn") or {}
                    if params.get("threadId") == thread_id and turn.get("id") == turn_id:
                        matched = list(self.notifications[: idx + 1])
                        del self.notifications[: idx + 1]
                        return matched
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError(f"timed out waiting for turn/completed on {thread_id}/{turn_id}")
            self._sock.settimeout(min(remaining, 1.0))
            try:
                msg = self._recv()
            except socket.timeout:
                continue
            if "method" in msg and "id" in msg:
                continue
            if "method" in msg:
                self.notifications.append(msg)

    def run_turn(self, thread_id: str, text: str, timeout: float = 15.0) -> tuple[str, list[dict]]:
        """Start a turn on thread_id and wait via thread/read (includeTurns=False) until idle."""
        self.notifications.clear()
        before_reqs = len(self.server.requests) if self.server is not None else None
        res = self.call("turn/start", {"threadId": thread_id, "input": [{"type": "text", "text": text}]})
        turn_id = res["turn"]["id"]
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            snap = self.call("thread/read", {"threadId": thread_id, "includeTurns": False})["thread"]
            is_idle = snap.get("status", {}).get("type") == "idle"
            req_done = before_reqs is None or len(self.server.requests) > before_reqs
            if is_idle and req_done:
                return turn_id, list(self.notifications)
            time.sleep(0.05)
        raise TimeoutError(f"timed out waiting for turn {turn_id} on {thread_id} to complete")

    def hooks_list(self, *, cwds=None, thread_id=None) -> dict:
        params = {}
        if cwds is not None:
            params["cwds"] = [str(p) for p in cwds]
        if thread_id is not None:
            params["threadId"] = thread_id
        return self.call("hooks/list", params)

    def close(self):
        self._sock.close()

    def __enter__(self):
        return self

    def __exit__(self, exc_type, exc, tb):
        self.close()


def hook_notifications(messages: list[dict], method: str, event_name: str, *, thread_id: str | None = None) -> list[dict]:
    """Filter captured daemon notifications by JSON-RPC method, hook eventName, and optional threadId."""
    out = []
    for msg in messages:
        if msg.get("method") != method:
            continue
        params = msg.get("params") or {}
        if thread_id is not None and params.get("threadId") != thread_id:
            continue
        if (params.get("run") or {}).get("eventName") == event_name:
            out.append(params)
    return out


def assert_trace_has(trace_file: Path, expected: dict) -> None:
    """Assert that trace_file contains an exact matching JSONL receipt."""
    records = read_jsonl(trace_file)
    assert expected in records, f"Missing expected trace receipt {expected!r} in {records!r}"
