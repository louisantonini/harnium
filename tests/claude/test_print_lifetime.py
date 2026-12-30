"""Targeted lifetime, descriptor, race, and non-pipe stdout checks for claude cli.print and cli.print.stream."""

from __future__ import annotations

import errno
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import select
import selectors
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest

from verification.contracts import harnctl_binary

from . import REVISION
from verification.checks import verify_installed_version
from verification.versions import installed_version

BINARY = harnctl_binary().resolve(strict=True)

MOCK_CLAUDE = f"""#!{sys.executable}
import json, os, signal, sys, time
from pathlib import Path

if sys.argv[1:] == ["--version"]:
    print(os.environ["CLAUDE_REVISION"] + " (Claude Code)")
    sys.exit(0)

state_dir = Path(os.environ["MOCK_STATE_DIR"])
mode = os.environ.get("MOCK_MODE", "ok")
is_stream = "stream-json" in sys.argv


def write_atomic(path, text):
    tmp = path.with_name(f".{{path.name}}.tmp.{{os.getpid()}}")
    tmp.write_text(text)
    os.replace(tmp, path)


# Record inherited open fds >= 3 without opening /dev/fd.
open_fds = []
for fd in range(3, 64):
    try:
        os.fstat(fd)
        open_fds.append(fd)
    except OSError:
        pass
# Docker's amd64 translator retains two executable handles and its own
# binary at each exec. Match the complete launch chain, including paths.
translator = "/run/rosetta/rosetta"
if open_fds and sys.platform == "linux":
    expected = []
    for exe in ({str(BINARY)!r}, {str(BINARY)!r}, str(Path(sys.executable).resolve())):
        expected.extend([exe, exe, translator])
    if [os.readlink(f"/proc/self/fd/{{fd}}") for fd in open_fds] == expected:
        open_fds = []
write_atomic(state_dir / f"fds_{{os.getpid()}}.json", json.dumps(open_fds))
write_atomic(state_dir / f"pid_{{os.getpid()}}", str(os.getpid()))

if mode == "startup_hold":
    write_atomic(state_dir / "ready", str(os.getpid()))
    time.sleep(10.0)
    write_atomic(state_dir / "survived", "bad")
    sys.exit(0)

if mode == "ignore_sigterm":
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    write_atomic(state_dir / "ready", str(os.getpid()))
    time.sleep(10.0)
    write_atomic(state_dir / "survived", "bad")
    sys.exit(0)

if mode == "hold_stream_after_init":
    if is_stream:
        print(json.dumps({{"type": "system", "subtype": "init", "session_id": "s1"}}), flush=True)
    write_atomic(state_dir / "ready", str(os.getpid()))
    time.sleep(10.0)
    write_atomic(state_dir / "survived", "bad")
    sys.exit(0)

if mode == "slow_ok":
    time.sleep(0.4)

if is_stream:
    print(json.dumps({{"type": "system", "subtype": "init", "session_id": "s1"}}), flush=True)
    print(json.dumps({{"type": "assistant", "message": {{"content": [{{"type": "text", "text": "mock-ok"}}]}}, "session_id": "s1"}}), flush=True)
    print(json.dumps({{"type": "result", "subtype": "success", "is_error": False, "result": "mock-ok", "session_id": "s1"}}), flush=True)
else:
    print(json.dumps({{"type": "result", "subtype": "success", "is_error": False, "result": "mock-ok", "session_id": "s1"}}), flush=True)
"""


def ps_alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        pass
    try:
        res = subprocess.run(
            ["ps", "-p", str(pid), "-o", "stat="],
            capture_output=True,
            text=True,
            timeout=2.0,
        )
    except subprocess.TimeoutExpired:
        return True
    stat = res.stdout.strip()
    return res.returncode == 0 and bool(stat)


def _close_pipes(*pipes) -> None:
    for pipe in pipes:
        if pipe is not None and not pipe.closed:
            try:
                pipe.close()
            except OSError:
                pass


def _read_available_nonblocking(pipe) -> bytes:
    if pipe is None or pipe.closed:
        return b""
    fd = pipe.fileno()
    was_blocking = os.get_blocking(fd)
    os.set_blocking(fd, False)
    chunks: list[bytes] = []
    try:
        while True:
            try:
                chunk = os.read(fd, 8192)
            except BlockingIOError:
                break
            if not chunk:
                break
            chunks.append(chunk)
    finally:
        try:
            os.set_blocking(fd, was_blocking)
        except OSError:
            pass
    return b"".join(chunks)


def _read_pipe_bounded(pipe, timeout: float, stop_on_newline: bool = False) -> bytes:
    if pipe is None or pipe.closed:
        return b""
    fd = pipe.fileno()
    was_blocking = os.get_blocking(fd)
    os.set_blocking(fd, False)
    buf = bytearray()
    deadline = time.monotonic() + timeout
    with selectors.DefaultSelector() as sel:
        sel.register(fd, selectors.EVENT_READ)
        try:
            while not (stop_on_newline and b"\n" in buf):
                remaining = deadline - time.monotonic()
                if remaining <= 0 or not sel.select(timeout=remaining):
                    if stop_on_newline:
                        raise TimeoutError("timed out waiting for stdout line")
                    break
                try:
                    chunk = os.read(fd, 8192)
                except BlockingIOError:
                    continue
                if not chunk:
                    break
                buf.extend(chunk)
        finally:
            try:
                os.set_blocking(fd, was_blocking)
            except OSError:
                pass
    return bytes(buf)


def _drain_pipe_bounded(pipe, timeout: float = 1.0) -> bytes:
    return _read_pipe_bounded(pipe, timeout=timeout, stop_on_newline=False)


def _readline_bounded(pipe, timeout: float = 5.0) -> str:
    return _read_pipe_bounded(pipe, timeout=timeout, stop_on_newline=True).decode(
        "utf-8", errors="replace"
    )


def _cleanup_proc(proc: subprocess.Popen, *pids: int | None) -> None:
    if proc.poll() is None:
        proc.kill()
        try:
            proc.wait(timeout=2.0)
        except subprocess.TimeoutExpired:
            pass
    _close_pipes(proc.stdin, proc.stdout, proc.stderr)
    for pid in pids:
        if pid:
            reap_pid(pid)


def reap_pid(pid: int) -> None:
    if not ps_alive(pid):
        return
    for sig in (signal.SIGTERM, signal.SIGKILL):
        try:
            os.kill(pid, sig)
        except ProcessLookupError:
            return
        deadline = time.monotonic() + 1.0
        while time.monotonic() < deadline:
            if not ps_alive(pid):
                return
            time.sleep(0.05)


class PrintLifetimeMockTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="harnctl-test-print-life-")
        self.root = Path(self.tmp.name).resolve()
        self.bin_dir = self.root / "bin"
        self.bin_dir.mkdir()
        self.state_dir = self.root / "state"
        self.state_dir.mkdir()
        self.fake = self.bin_dir / "claude"
        self.fake.write_text(MOCK_CLAUDE, encoding="utf-8")
        self.fake.chmod(0o700)
        self.base_env = {
            "PATH": f"{self.bin_dir}:{os.environ['PATH']}",
            "HOME": str(self.root),
            "TMPDIR": str(self.root),
            "CLAUDE_CONFIG_DIR": str(self.root / ".claude"),
            "CLAUDE_REVISION": REVISION,
            "MOCK_STATE_DIR": str(self.state_dir),
        }

    def tearDown(self):
        for p in self.root.rglob("pid_*"):
            try:
                reap_pid(int(p.read_text().strip()))
            except (ValueError, OSError):
                pass
        self.tmp.cleanup()

    def _wait_ready_pid(
        self,
        state_dir: Path | None = None,
        timeout: float = 5.0,
        proc: subprocess.Popen | None = None,
    ) -> int:
        target = (state_dir or self.state_dir) / "ready"
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            try:
                raw = target.read_text().strip()
            except FileNotFoundError:
                raw = ""
            if raw:
                return int(raw)
            if proc is not None and proc.poll() is not None:
                err = _drain_pipe_bounded(proc.stderr, timeout=0.5) if proc.stderr else b""
                self.fail(f"harnctl exited early rc={proc.returncode} before mock ready: {err!r}")
            time.sleep(0.02)
        self.fail("mock claude did not signal ready")

    def test_no_leaked_fds_and_non_pipe_stdout_succeeds(self):
        for mode_args in (["cli", "print", "hi"], ["cli", "print", "stream", "hi"]):
            # 1. Pipe stdout
            res_pipe = subprocess.run(
                [str(BINARY), "claude", *mode_args],
                cwd=self.root,
                env=self.base_env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=10,
            )
            self.assertEqual(res_pipe.returncode, 0, res_pipe.stderr)
            self.assertIn("mock-ok", res_pipe.stdout)

            # 2. Regular file stdout (must not falsely trigger stdout disconnect)
            out_file = self.root / f"out_{len(mode_args)}.txt"
            with out_file.open("w") as fh:
                res_file = subprocess.run(
                    [str(BINARY), "claude", *mode_args],
                    cwd=self.root,
                    env=self.base_env,
                    stdin=subprocess.DEVNULL,
                    stdout=fh,
                    stderr=subprocess.PIPE,
                    text=True,
                    timeout=10,
                )
            self.assertEqual(res_file.returncode, 0, res_file.stderr)
            self.assertIn("mock-ok", out_file.read_text())

            # 3. /dev/null stdout
            res_null = subprocess.run(
                [str(BINARY), "claude", *mode_args],
                cwd=self.root,
                env=self.base_env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
                text=True,
                timeout=10,
            )
            self.assertEqual(res_null.returncode, 0, res_null.stderr)

        fd_files = list(self.state_dir.glob("fds_*.json"))
        self.assertTrue(fd_files)
        for fd_file in fd_files:
            self.assertEqual(json.loads(fd_file.read_text()), [], f"leaked fds in {fd_file.name}")

    def test_mid_stream_stdout_disconnect_after_init_event(self):
        env = {**self.base_env, "MOCK_MODE": "hold_stream_after_init"}
        proc = subprocess.Popen(
            [str(BINARY), "claude", "cli", "print", "stream", "hi"],
            cwd=self.root,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        child_pid = None
        try:
            child_pid = self._wait_ready_pid(proc=proc)
            line = _readline_bounded(proc.stdout, timeout=5.0)
            self.assertTrue(line, "expected first NDJSON event before disconnect")
            rec = json.loads(line)
            self.assertEqual(rec["meta"]["binding"], "print.stream")
            self.assertEqual(rec["result"]["type"], "system")

            proc.stdout.close()
            rc = proc.wait(timeout=5.0)
            self.assertNotEqual(rc, 0)
            deadline = time.monotonic() + 5.0
            while ps_alive(child_pid) and time.monotonic() < deadline:
                time.sleep(0.05)
            self.assertFalse(ps_alive(child_pid), f"child {child_pid} survived mid-stream stdout close")
            self.assertFalse((self.state_dir / "survived").exists())
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5)
            if proc.stdout and not proc.stdout.closed:
                proc.stdout.close()
            if proc.stderr and not proc.stderr.closed:
                proc.stderr.close()
            if child_pid:
                reap_pid(child_pid)

    def test_escalates_when_child_ignores_sigterm(self):
        for mode_args in (["cli", "print", "hi"], ["cli", "print", "stream", "hi"]):
            for trigger in ("SIGTERM", "stdout_disconnect"):
                sub_state = self.root / f"state_{len(mode_args)}_{trigger}"
                sub_state.mkdir()
                env = {**self.base_env, "MOCK_STATE_DIR": str(sub_state), "MOCK_MODE": "ignore_sigterm"}
                proc = subprocess.Popen(
                    [str(BINARY), "claude", *mode_args],
                    cwd=self.root,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                )
                child_pid = None
                try:
                    child_pid = self._wait_ready_pid(sub_state)
                    if trigger == "SIGTERM":
                        os.kill(proc.pid, signal.SIGTERM)
                    else:
                        proc.stdout.close()
                    rc = proc.wait(timeout=6.0)
                    self.assertNotEqual(rc, 0)
                    deadline = time.monotonic() + 5.0
                    while ps_alive(child_pid) and time.monotonic() < deadline:
                        time.sleep(0.05)
                    self.assertFalse(ps_alive(child_pid), f"{mode_args} {trigger}: child ignored SIGTERM and survived")
                finally:
                    if proc.poll() is None:
                        proc.kill()
                        proc.wait(timeout=5)
                    for pipe in (proc.stdout, proc.stderr):
                        if pipe and not pipe.closed:
                            pipe.close()
                    if child_pid:
                        reap_pid(child_pid)

    def test_sigkill_to_harnctl_alone_stops_child(self):
        for mode_args in (["cli", "print", "hi"], ["cli", "print", "stream", "hi"]):
            sub_state = self.root / f"state_kill_{len(mode_args)}"
            sub_state.mkdir()
            env = {**self.base_env, "MOCK_STATE_DIR": str(sub_state), "MOCK_MODE": "hold_stream_after_init"}
            proc = subprocess.Popen(
                [str(BINARY), "claude", *mode_args],
                cwd=self.root,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            child_pid = None
            try:
                child_pid = self._wait_ready_pid(sub_state)
                os.kill(proc.pid, signal.SIGKILL)
                self.assertEqual(proc.wait(timeout=5.0), -signal.SIGKILL)
                deadline = time.monotonic() + 5.0
                while ps_alive(child_pid) and time.monotonic() < deadline:
                    time.sleep(0.05)
                self.assertFalse(ps_alive(child_pid), f"{mode_args}: child survived SIGKILL to harnctl")
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)
                for pipe in (proc.stdout, proc.stderr):
                    if pipe and not pipe.closed:
                        pipe.close()
                if child_pid:
                    reap_pid(child_pid)

    def test_concurrent_sibling_survives_target_sigkill(self):
        env_sib = {**self.base_env, "MOCK_MODE": "slow_ok"}
        sub_state = self.root / "state_sib_tgt"
        sub_state.mkdir()
        env_tgt = {**self.base_env, "MOCK_STATE_DIR": str(sub_state), "MOCK_MODE": "hold_stream_after_init"}

        sib = subprocess.Popen(
            [str(BINARY), "claude", "cli", "print", "hi"],
            cwd=self.root,
            env=env_sib,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        tgt = subprocess.Popen(
            [str(BINARY), "claude", "cli", "print", "hi"],
            cwd=self.root,
            env=env_tgt,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        tgt_child = None
        try:
            tgt_child = self._wait_ready_pid(sub_state)
            os.kill(tgt.pid, signal.SIGKILL)
            self.assertEqual(tgt.wait(timeout=5.0), -signal.SIGKILL)
            sib_out, sib_err = sib.communicate(timeout=10.0)
            self.assertEqual(sib.returncode, 0, sib_err)
            self.assertIn("mock-ok", sib_out)
        finally:
            for p in (sib, tgt):
                if p.poll() is None:
                    p.kill()
                    p.wait(timeout=5)
                for pipe in (p.stdout, p.stderr):
                    if pipe and not pipe.closed:
                        pipe.close()
            if tgt_child:
                reap_pid(tgt_child)

    def test_controller_death_during_startup_stops_child_without_output(self):
        cases = (
            ("startup_hold", "SIGKILL"),
            ("startup_hold", "SIGTERM"),
            ("startup_hold", "stdout_disconnect"),
            ("ignore_sigterm", "SIGKILL"),
        )
        for mode_args in (["cli", "print", "hi"], ["cli", "print", "stream", "hi"]):
            mode_label = "stream" if "stream" in mode_args else "print"
            for mock_mode, trigger in cases:
                with self.subTest(mode=mode_label, mock_mode=mock_mode, trigger=trigger):
                    sub_state = self.root / f"state_startup_{mode_label}_{mock_mode}_{trigger}"
                    sub_state.mkdir()
                    env = {
                        **self.base_env,
                        "MOCK_STATE_DIR": str(sub_state),
                        "MOCK_MODE": mock_mode,
                    }
                    proc = subprocess.Popen(
                        [str(BINARY), "claude", *mode_args],
                        cwd=self.root,
                        env=env,
                        stdin=subprocess.DEVNULL,
                        stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE,
                    )
                    child_pid = None
                    try:
                        child_pid = self._wait_ready_pid(sub_state, timeout=5.0, proc=proc)
                        self.assertTrue(ps_alive(child_pid), f"child {child_pid} not alive after ready")
                        self.assertIsNone(proc.poll(), "harnctl exited before controller death trigger")
                        self.assertEqual(
                            _read_available_nonblocking(proc.stdout),
                            b"",
                            "unexpected stdout emitted before startup loss",
                        )

                        if trigger == "SIGKILL":
                            os.kill(proc.pid, signal.SIGKILL)
                        elif trigger == "SIGTERM":
                            os.kill(proc.pid, signal.SIGTERM)
                        else:
                            proc.stdout.close()

                        rc = proc.wait(timeout=5.0)
                        if trigger == "SIGKILL":
                            self.assertEqual(rc, -signal.SIGKILL)
                        else:
                            self.assertNotEqual(rc, 0)

                        deadline = time.monotonic() + 5.0
                        while ps_alive(child_pid) and time.monotonic() < deadline:
                            time.sleep(0.05)
                        self.assertFalse(
                            ps_alive(child_pid),
                            f"{mode_label} {mock_mode} {trigger}: child {child_pid} survived startup loss",
                        )
                        self.assertFalse((sub_state / "survived").exists())
                        self.assertEqual(
                            json.loads((sub_state / f"fds_{child_pid}.json").read_text()),
                            [],
                        )

                        if trigger != "stdout_disconnect":
                            self.assertEqual(_drain_pipe_bounded(proc.stdout, timeout=1.0), b"")
                        _drain_pipe_bounded(proc.stderr, timeout=1.0)
                    finally:
                        _cleanup_proc(proc, child_pid)


def _process_table() -> list[dict]:
    res = subprocess.run(
        ["ps", "-axo", "pid=,ppid=,pgid=,stat=,comm="],
        capture_output=True,
        text=True,
        timeout=2.0,
    )
    if res.returncode != 0:
        return []
    rows = []
    for line in res.stdout.splitlines():
        parts = line.split(None, 4)
        if len(parts) < 5:
            continue
        try:
            pid = int(parts[0])
            ppid = int(parts[1])
            pgid = int(parts[2])
        except ValueError:
            continue
        rows.append(
            {
                "pid": pid,
                "ppid": ppid,
                "pgid": pgid,
                "stat": parts[3],
                "comm": parts[4].strip(),
            }
        )
    return rows


def _descendants_of(root_pid: int) -> list[dict]:
    rows = _process_table()
    by_ppid: dict[int, list[dict]] = {}
    for row in rows:
        by_ppid.setdefault(row["ppid"], []).append(row)
    found = []
    queue = list(by_ppid.get(root_pid, []))
    seen = {root_pid}
    while queue:
        cur = queue.pop(0)
        if cur["pid"] in seen:
            continue
        seen.add(cur["pid"])
        found.append(cur)
        queue.extend(by_ppid.get(cur["pid"], []))
    return found


def _ps_info(pid: int) -> dict | None:
    res = subprocess.run(
        ["ps", "-p", str(pid), "-o", "pid=,ppid=,pgid=,stat=,comm="],
        capture_output=True,
        text=True,
        timeout=2.0,
    )
    out = res.stdout.strip()
    if res.returncode != 0 or not out:
        return None
    parts = out.split(None, 4)
    if len(parts) < 5:
        return None
    return {
        "pid": int(parts[0]),
        "ppid": int(parts[1]),
        "pgid": int(parts[2]),
        "stat": parts[3],
        "comm": parts[4].strip(),
    }


def _arm_kqueue_exit_watch(pids: list[int]) -> tuple[select.kqueue, set[int]]:
    kq = select.kqueue()
    changelist = [
        select.kevent(
            pid,
            filter=select.KQ_FILTER_PROC,
            flags=select.KQ_EV_ADD | select.KQ_EV_ONESHOT,
            fflags=select.KQ_NOTE_EXIT,
        )
        for pid in pids
    ]
    pending = set(pids)
    try:
        events = kq.control(changelist, len(changelist), 0)
        for ev in events:
            if ev.flags & select.KQ_EV_ERROR:
                if ev.data != errno.ESRCH:
                    raise OSError(ev.data, f"kevent registration failed for pid {ev.ident}")
                pending.discard(ev.ident)
            elif ev.fflags & select.KQ_NOTE_EXIT:
                pending.discard(ev.ident)
    except Exception:
        kq.close()
        raise
    return kq, pending


def _await_kqueue_exit(kq: select.kqueue, pending: set[int], timeout: float = 5.0) -> None:
    deadline = time.monotonic() + timeout
    while pending:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise AssertionError(f"timed out waiting via kqueue for pids to exit: {sorted(pending)}")
        events = kq.control(None, len(pending), remaining)
        if not events:
            raise AssertionError(f"kqueue returned no exit events before deadline for {sorted(pending)}")
        for ev in events:
            if ev.flags & select.KQ_EV_ERROR:
                if ev.data != errno.ESRCH:
                    raise OSError(ev.data, f"kevent wait error for pid {ev.ident}")
                pending.discard(ev.ident)
            elif ev.fflags & select.KQ_NOTE_EXIT:
                pending.discard(ev.ident)


class _ReusableThreadingHTTPServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


class _LoopbackMessagesServer:
    """Isolated loopback Anthropic Messages SSE endpoint for native pre-ready tests."""

    def __init__(self) -> None:
        self.lock = threading.Lock()
        self.reqs: list[tuple[str, str]] = []
        self.req_arrived = threading.Event()
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def do_GET(self):
                with outer.lock:
                    outer.reqs.append(("GET", self.path))
                self.send_response(404)
                self.send_header("Content-Length", "0")
                self.end_headers()

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                body = json.loads(self.rfile.read(length))
                path = self.path.split("?")[0]
                with outer.lock:
                    outer.reqs.append(("POST", self.path))
                if path != "/v1/messages":
                    self.send_response(404)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                outer.req_arrived.set()
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Cache-Control", "no-cache")
                self.send_header("Connection", "close")
                self.end_headers()

                def emit(kind: str, **fields):
                    payload = json.dumps({"type": kind, **fields})
                    self.wfile.write(f"event: {kind}\ndata: {payload}\n\n".encode())
                    self.wfile.flush()

                emit(
                    "message_start",
                    message={
                        "id": "msg_pre_ready_ctrl",
                        "type": "message",
                        "role": "assistant",
                        "model": body.get("model", "claude-test"),
                        "content": [],
                        "usage": {"input_tokens": 5, "output_tokens": 0},
                    },
                )
                emit("content_block_start", index=0, content_block={"type": "text", "text": ""})
                emit(
                    "content_block_delta",
                    index=0,
                    delta={"type": "text_delta", "text": "sync-released-ok"},
                )
                emit("content_block_stop", index=0)
                emit(
                    "message_delta",
                    delta={"stop_reason": "end_turn", "stop_sequence": None},
                    usage={"output_tokens": 3},
                )
                emit("message_stop")

        self.server = _ReusableThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    @property
    def port(self) -> int:
        return self.server.server_port

    def snapshot_reqs(self) -> list[tuple[str, str]]:
        with self.lock:
            return list(self.reqs)

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self.server.shutdown()
        self.server.server_close()


class _NativePreReadyFixture:
    """Disposable isolated Claude workspace with a socket-gated MCP startup sync."""

    def __init__(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="hcp-")
        self.root = Path(self.tmp.name).resolve()
        self.home = self.root / "home"
        self.cfg = self.root / "cfg"
        self.proj = self.root / "proj"
        self.tmp_dir = self.root / "tmp"
        for d in (self.home, self.cfg, self.proj, self.tmp_dir):
            d.mkdir(mode=0o700)

        self.sock_path = self.root / "s.sock"
        if len(os.fsencode(self.sock_path)) >= 100:
            raise RuntimeError(f"AF_UNIX socket path too long: {self.sock_path}")
        self.srv_sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.srv_sock.bind(str(self.sock_path))
        self.srv_sock.listen(4)
        self.srv_sock.settimeout(15.0)

        self.mcp_script = self.root / "mcp_sync.py"
        self.mcp_script.write_text(
            f"""#!{sys.executable}
import json, os, socket, sys

sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
sock.settimeout(15.0)
sock.connect({str(self.sock_path)!r})
sock.sendall((json.dumps({{"pid": os.getpid(), "ppid": os.getppid(), "pgid": os.getpgrp()}}) + "\\n").encode())
release = sock.recv(16)
sock.close()
if not release:
    sys.exit(1)

for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    msg = json.loads(line)
    if "id" not in msg:
        continue
    method = msg.get("method")
    if method == "initialize":
        result = {{"protocolVersion": "2024-11-05", "capabilities": {{}}, "serverInfo": {{"name": "sync", "version": "1.0"}}}}
    elif method == "tools/list":
        result = {{"tools": []}}
    else:
        result = {{}}
    sys.stdout.write(json.dumps({{"jsonrpc": "2.0", "id": msg["id"], "result": result}}) + "\\n")
    sys.stdout.flush()
""",
            encoding="utf-8",
        )
        self.mcp_script.chmod(0o700)
        (self.proj / ".mcp.json").write_text(
            json.dumps({"mcpServers": {"sync": {"command": str(self.mcp_script), "args": []}}}),
            encoding="utf-8",
        )
        (self.cfg / "settings.json").write_text(
            json.dumps({"enableAllProjectMcpServers": True}),
            encoding="utf-8",
        )
        self.http_srv = _LoopbackMessagesServer()

    def env(self) -> dict[str, str]:
        return {
            "PATH": os.environ["PATH"],
            "HOME": str(self.home),
            "XDG_CONFIG_HOME": str(self.home),
            "XDG_CACHE_HOME": str(self.home),
            "TMPDIR": str(self.tmp_dir),
            "CLAUDE_CONFIG_DIR": str(self.cfg),
            "ANTHROPIC_AUTH_TOKEN": "local-test-token",
            "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{self.http_srv.port}",
            "DISABLE_AUTOUPDATER": "1",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
        }

    def accept_startup_sync(self, proc: subprocess.Popen, timeout: float = 15.0) -> tuple[socket.socket, dict]:
        self.srv_sock.settimeout(timeout)
        try:
            conn, _ = self.srv_sock.accept()
        except TimeoutError as exc:
            rc = proc.poll()
            err = _drain_pipe_bounded(proc.stderr, timeout=0.5) if proc.stderr else b""
            raise AssertionError(
                f"native claude did not reach pre-ready startup sync (rc={rc}): {err!r}"
            ) from exc
        conn.settimeout(5.0)
        raw = b""
        while b"\n" not in raw:
            chunk = conn.recv(4096)
            if not chunk:
                break
            raw += chunk
        return conn, json.loads(raw.decode("utf-8").strip())

    def has_sync_connection(self) -> bool:
        prev_timeout = self.srv_sock.gettimeout()
        self.srv_sock.setblocking(False)
        try:
            conn, _ = self.srv_sock.accept()
            conn.close()
            return True
        except BlockingIOError:
            return False
        finally:
            self.srv_sock.settimeout(prev_timeout)

    def __enter__(self):
        self.http_srv.__enter__()
        return self

    def __exit__(self, exc_type, exc, tb):
        try:
            self.srv_sock.close()
        except OSError:
            pass
        self.http_srv.__exit__(exc_type, exc, tb)
        self.tmp.cleanup()


class PrintLifetimeNativePreReadyTests(unittest.TestCase):
    """Real native pre-ready controller loss checks for cli.print and cli.print.stream."""

    @classmethod
    def setUpClass(cls) -> None:
        if not hasattr(select, "kqueue"):
            raise unittest.SkipTest("kqueue process exit monitoring required")
        claude_bin = shutil.which("claude")
        if not claude_bin:
            raise AssertionError("real native claude binary not found in PATH")
        cls.claude_bin = claude_bin
        cls.revision = installed_version("claude")
        if not verify_installed_version("claude", cls.revision):
            raise AssertionError(f"installed claude {cls.revision} does not satisfy compatibility requirement")

    @staticmethod
    def _mode_cli_args(mode: str) -> list[str]:
        cmd = ["claude", "cli", "print"]
        if mode == "stream":
            cmd.append("stream")
        cmd.extend(["--no-session-persistence", "hello"])
        return cmd

    @staticmethod
    def _mode_native_args(mode: str) -> list[str]:
        if mode == "stream":
            return ["--print", "--output-format", "stream-json", "--verbose", "--no-session-persistence", "--", "hello"]
        return ["--print", "--output-format", "json", "--no-session-persistence", "--", "hello"]

    def _assert_no_lingering(self, root_pid: int, tracked_pids: list[int], cfg_dir: Path) -> None:
        self.assertEqual(_descendants_of(root_pid), [], f"unexpected lingering descendants of {root_pid}")
        survivors = [info for pid in tracked_pids if (info := _ps_info(pid)) is not None or ps_alive(pid)]
        self.assertEqual(survivors, [], f"lingering processes remained: {survivors}")
        proj_dir = cfg_dir / "projects"
        transcripts = list(proj_dir.rglob("*.jsonl")) if proj_dir.exists() else []
        self.assertEqual(transcripts, [], f"unexpected persisted transcripts: {transcripts}")

    def test_pre_ready_no_child_yet_controller_loss(self):
        for mode in ("print", "stream"):
            with self.subTest(mode=mode, stage="cli_stdout_disconnect_before_spawn"):
                with _NativePreReadyFixture() as fx:
                    r_fd, w_fd = os.pipe()
                    os.close(r_fd)
                    proc = None
                    try:
                        proc = subprocess.Popen(
                            [str(BINARY), *self._mode_cli_args(mode)],
                            cwd=fx.proj,
                            env=fx.env(),
                            stdin=subprocess.DEVNULL,
                            stdout=w_fd,
                            stderr=subprocess.PIPE,
                        )
                    finally:
                        os.close(w_fd)
                    try:
                        kq, pending = _arm_kqueue_exit_watch([proc.pid])
                        try:
                            _await_kqueue_exit(kq, pending, timeout=5.0)
                        finally:
                            kq.close()
                        rc = proc.wait(timeout=1.0)
                        err = _drain_pipe_bounded(proc.stderr, timeout=1.0).decode("utf-8", errors="replace")
                        self.assertNotEqual(rc, 0)
                        self.assertIn("stdout disconnected", err)
                        self.assertFalse(fx.has_sync_connection(), "child unexpectedly started despite disconnected stdout")
                        self.assertEqual(fx.http_srv.snapshot_reqs(), [])
                        self._assert_no_lingering(proc.pid, [proc.pid], fx.cfg)
                    finally:
                        _cleanup_proc(proc)

            for sup_reason in ("life_pipe_closed", "dead_expected_ppid"):
                with self.subTest(mode=mode, stage=f"supervisor_{sup_reason}_before_spawn"):
                    with _NativePreReadyFixture() as fx:
                        native_args = self._mode_native_args(mode)
                        if sup_reason == "life_pipe_closed":
                            r_fd, w_fd = os.pipe()
                            os.close(w_fd)
                            expected_ppid = os.getpid()
                        else:
                            dead_helper = subprocess.Popen([sys.executable, "-c", "pass"])
                            dead_helper.wait(timeout=5.0)
                            expected_ppid = dead_helper.pid
                            r_fd, w_fd = os.pipe()
                        proc = None
                        try:
                            proc = subprocess.Popen(
                                [str(BINARY), "__internal-claude-print-supervisor", str(expected_ppid), *native_args],
                                cwd=fx.proj,
                                env=fx.env(),
                                stdin=r_fd,
                                stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE,
                            )
                        finally:
                            os.close(r_fd)
                        try:
                            kq, pending = _arm_kqueue_exit_watch([proc.pid])
                            try:
                                _await_kqueue_exit(kq, pending, timeout=5.0)
                            finally:
                                kq.close()
                            rc = proc.wait(timeout=1.0)
                            self.assertNotEqual(rc, 0)
                            self.assertEqual(_drain_pipe_bounded(proc.stdout, timeout=1.0), b"")
                            _drain_pipe_bounded(proc.stderr, timeout=1.0)
                            self.assertFalse(fx.has_sync_connection(), f"claude spawned despite {sup_reason}")
                            self.assertEqual(fx.http_srv.snapshot_reqs(), [])
                            self._assert_no_lingering(proc.pid, [proc.pid], fx.cfg)
                        finally:
                            if sup_reason != "life_pipe_closed":
                                os.close(w_fd)
                            _cleanup_proc(proc)

    def test_pre_ready_child_in_startup_controller_loss(self):
        for mode in ("print", "stream"):
            for trigger in ("SIGTERM", "SIGKILL", "stdout_disconnect"):
                with self.subTest(mode=mode, trigger=trigger):
                    with _NativePreReadyFixture() as fx:
                        proc = subprocess.Popen(
                            [str(BINARY), *self._mode_cli_args(mode)],
                            cwd=fx.proj,
                            env=fx.env(),
                            stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE,
                            stderr=subprocess.PIPE,
                        )
                        conn = None
                        tracked_pids: list[int] = [proc.pid]
                        try:
                            conn, info = fx.accept_startup_sync(proc, timeout=15.0)
                            mcp_pid = int(info["pid"])
                            claude_pid = int(info["ppid"])

                            # Positively distinguish "child in startup before ready" from "no child yet".
                            self.assertIsNone(proc.poll(), "harnctl exited before controller loss trigger")
                            desc = _descendants_of(proc.pid)
                            sup_rows = [r for r in desc if r["ppid"] == proc.pid]
                            self.assertEqual(len(sup_rows), 1, f"expected 1 supervisor child, got {desc}")
                            sup_pid = sup_rows[0]["pid"]
                            claude_rows = [r for r in desc if r["pid"] == claude_pid]
                            self.assertEqual(len(claude_rows), 1, f"expected live claude pid={claude_pid} in {desc}")
                            self.assertEqual(claude_rows[0]["ppid"], sup_pid)
                            self.assertFalse(claude_rows[0]["stat"].startswith("Z"), claude_rows[0])
                            self.assertTrue(
                                "claude" in claude_rows[0]["comm"].lower() or self.revision in claude_rows[0]["comm"],
                                claude_rows[0],
                            )
                            self.assertEqual(claude_rows[0]["pgid"], claude_pid)
                            mcp_rows = [r for r in desc if r["pid"] == mcp_pid]
                            self.assertEqual(len(mcp_rows), 1, f"expected live sync mcp child pid={mcp_pid} in {desc}")
                            self.assertEqual(mcp_rows[0]["pgid"], claude_pid)
                            tracked_pids = [proc.pid, sup_pid, claude_pid, mcp_pid]

                            # Confirm native has NOT reached ready yet (0 stdout, 0 HTTP requests).
                            self.assertEqual(
                                _read_available_nonblocking(proc.stdout),
                                b"",
                                f"{mode} emitted stdout before native ready",
                            )
                            self.assertFalse(fx.http_srv.req_arrived.is_set())
                            self.assertEqual(fx.http_srv.snapshot_reqs(), [])

                            kq, pending = _arm_kqueue_exit_watch(tracked_pids)
                            try:
                                if trigger == "SIGTERM":
                                    os.kill(proc.pid, signal.SIGTERM)
                                elif trigger == "SIGKILL":
                                    os.kill(proc.pid, signal.SIGKILL)
                                else:
                                    proc.stdout.close()

                                _await_kqueue_exit(kq, pending, timeout=5.0)
                            finally:
                                kq.close()

                            rc = proc.wait(timeout=1.0)
                            if trigger == "SIGKILL":
                                self.assertEqual(rc, -signal.SIGKILL)
                            else:
                                self.assertNotEqual(rc, 0)

                            conn.settimeout(2.0)
                            self.assertEqual(conn.recv(16), b"", "startup sync peer remained open after loss")
                            if trigger != "stdout_disconnect":
                                self.assertEqual(_drain_pipe_bounded(proc.stdout, timeout=1.0), b"")
                            _drain_pipe_bounded(proc.stderr, timeout=1.0)

                            self.assertFalse(fx.http_srv.req_arrived.is_set())
                            self.assertEqual(fx.http_srv.snapshot_reqs(), [])
                            self._assert_no_lingering(proc.pid, tracked_pids, fx.cfg)
                        finally:
                            if conn is not None:
                                try:
                                    conn.close()
                                except OSError:
                                    pass
                            extra_pids = [r["pid"] for r in _descendants_of(proc.pid)]
                            _cleanup_proc(proc, *tracked_pids[1:], *extra_pids)

    def test_pre_ready_sync_releases_to_native_ready_and_completes(self):
        for mode in ("print", "stream"):
            with self.subTest(mode=mode):
                with _NativePreReadyFixture() as fx:
                    proc = subprocess.Popen(
                        [str(BINARY), *self._mode_cli_args(mode)],
                        cwd=fx.proj,
                        env=fx.env(),
                        stdin=subprocess.DEVNULL,
                        stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE,
                    )
                    conn = None
                    tracked_pids: list[int] = [proc.pid]
                    try:
                        conn, info = fx.accept_startup_sync(proc, timeout=15.0)
                        mcp_pid = int(info["pid"])
                        claude_pid = int(info["ppid"])
                        desc = _descendants_of(proc.pid)
                        sup_rows = [r for r in desc if r["ppid"] == proc.pid]
                        self.assertEqual(len(sup_rows), 1, desc)
                        sup_pid = sup_rows[0]["pid"]
                        tracked_pids = [proc.pid, sup_pid, claude_pid, mcp_pid]

                        self.assertEqual(_read_available_nonblocking(proc.stdout), b"")
                        self.assertEqual(fx.http_srv.snapshot_reqs(), [])

                        kq, pending = _arm_kqueue_exit_watch(tracked_pids)
                        try:
                            conn.sendall(b"go\n")
                            conn.close()
                            conn = None
                            self.assertTrue(
                                fx.http_srv.req_arrived.wait(timeout=15.0),
                                f"{mode}: native claude did not reach /v1/messages after sync release",
                            )
                            out = _drain_pipe_bounded(proc.stdout, timeout=15.0).decode("utf-8", errors="replace")
                            err = _drain_pipe_bounded(proc.stderr, timeout=5.0).decode("utf-8", errors="replace")
                            _await_kqueue_exit(kq, pending, timeout=15.0)
                        finally:
                            kq.close()

                        rc = proc.wait(timeout=1.0)
                        self.assertEqual(rc, 0, f"{mode} failed after sync release: {err!r}")
                        self.assertIn("sync-released-ok", out)
                        self._assert_no_lingering(proc.pid, tracked_pids, fx.cfg)
                    finally:
                        if conn is not None:
                            try:
                                conn.close()
                            except OSError:
                                pass
                        extra_pids = [r["pid"] for r in _descendants_of(proc.pid)]
                        _cleanup_proc(proc, *tracked_pids[1:], *extra_pids)


if __name__ == "__main__":
    unittest.main()
