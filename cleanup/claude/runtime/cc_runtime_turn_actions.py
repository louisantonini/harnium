"""prompt.submit, prompt.queue, turn.steer, and turn.cancel verify native effects, isolation, and cleanup."""

MEMBERS = ["prompt.submit", "prompt.queue", "turn.cancel", "turn.steer"]

from contextlib import contextmanager
import errno
import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import select
import signal
import socket
import stat
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time

sys.dont_write_bytecode = True
from fixture import binary

REVISION = os.environ["HARNCTL_TARGET_REVISION"]
TRACE_ARG = Path(sys.argv[2]).resolve(strict=True) if len(sys.argv) > 2 else None
HARNCTL_RAW = [str(binary), "claude"]
SCRIPT_DEADLINE_S = 140
READY_TIMEOUT_S = 20.0


def harnctl_with_trace(trace_path: Path) -> list[str]:
    return [str(binary), "claude", f"--trace={trace_path}"]


def snap(root: Path) -> dict[Path, tuple[int, str | bytes | None]]:
    out: dict[Path, tuple[int, str | bytes | None]] = {}
    for p in sorted(root.rglob("*")):
        st = p.lstat()
        if p.is_symlink():
            data: str | bytes | None = os.readlink(p)
        elif p.is_file():
            data = p.read_bytes()
        else:
            data = None
        out[p.relative_to(root)] = (st.st_mode, data)
    return out


def latest_user_msg(body: dict) -> dict:
    for msg in reversed(body.get("messages", [])):
        if msg.get("role") == "user":
            return msg
    return {}


class TurnActionsServer:
    """Loopback Anthropic Messages SSE server for held, queued, steered, and cancelled turns."""

    def __init__(self):
        self.lock = threading.Lock()
        self.requests: list[dict] = []
        self.blocked_reqs: list[tuple[str, str]] = []
        self.queue_entered = threading.Event()
        self.queue_release = threading.Event()
        self.steer_entered = threading.Event()
        self.steer_release = threading.Event()
        self.cancel_entered = threading.Event()
        self.cancel_release = threading.Event()
        self.abrupt_entered = threading.Event()
        self.abrupt_release = threading.Event()
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def _event(self, kind: str, **fields) -> None:
                data = json.dumps({"type": kind, **fields})
                self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())
                self.wfile.flush()

            def do_GET(self):
                with outer.lock:
                    outer.blocked_reqs.append(("GET", self.path))
                self.send_response(500)
                self.send_header("Content-Length", "0")
                self.end_headers()

            def do_CONNECT(self):
                with outer.lock:
                    outer.blocked_reqs.append(("CONNECT", self.path))
                self.send_response(500)
                self.end_headers()

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length) if length else b"{}"
                path = self.path.split("?")[0]
                if path == "/v1/messages/count_tokens":
                    resp = json.dumps({"input_tokens": 8}).encode()
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(resp)))
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.wfile.write(resp)
                    return
                if path != "/v1/messages":
                    with outer.lock:
                        outer.blocked_reqs.append(("POST", self.path))
                    self.send_response(500)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return

                body = json.loads(raw)
                with outer.lock:
                    outer.requests.append(body)
                    idx = len(outer.requests)

                last_msg = latest_user_msg(body)
                last_json = json.dumps(last_msg)

                if "cu-act-queue-hold" in last_json:
                    outer.queue_entered.set()
                    if not outer.queue_release.wait(timeout=15.0):
                        return
                elif "cu-act-cancel-hold" in last_json:
                    outer.cancel_entered.set()
                    if not outer.cancel_release.wait(timeout=15.0):
                        return
                elif "cu-act-abrupt-hold" in last_json:
                    outer.abrupt_entered.set()
                    if not outer.abrupt_release.wait(timeout=15.0):
                        return

                is_steer_tool = "cu-act-steer-hold" in last_json and "toolu_cu_steer" not in last_json
                is_steer_final = "toolu_cu_steer" in last_json

                try:
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Cache-Control", "no-cache")
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self._event(
                        "message_start",
                        message=dict(
                            id=f"msg_cu_act_{idx}",
                            type="message",
                            role="assistant",
                            model=body.get("model", "claude-test"),
                            content=[],
                            usage=dict(input_tokens=8, output_tokens=0),
                        ),
                    )
                    if is_steer_tool:
                        outer.steer_entered.set()
                        if not outer.steer_release.wait(timeout=15.0):
                            return
                        self._event(
                            "content_block_start",
                            index=0,
                            content_block=dict(type="tool_use", id="toolu_cu_steer", name="Bash", input={}),
                        )
                        self._event(
                            "content_block_delta",
                            index=0,
                            delta=dict(type="input_json_delta", partial_json=json.dumps({"command": "echo cu-steer-step"})),
                        )
                        self._event("content_block_stop", index=0)
                        self._event(
                            "message_delta",
                            delta=dict(stop_reason="tool_use", stop_sequence=None),
                            usage=dict(output_tokens=2),
                        )
                        self._event("message_stop")
                        return

                    reply_text = "steered-done" if is_steer_final else "local-ok"
                    self._event("content_block_start", index=0, content_block=dict(type="text", text=""))
                    self._event("content_block_delta", index=0, delta=dict(type="text_delta", text=reply_text))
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
        self.queue_release.set()
        self.steer_release.set()
        self.cancel_release.set()
        self.abrupt_release.set()
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=3)


def _ps_field(pid: int, field: str) -> str:
    res = subprocess.run(["ps", "-p", str(pid), "-o", f"{field}="], capture_output=True, text=True, timeout=5)
    return res.stdout.strip() if res.returncode == 0 else ""


def ps_info(pid: int, *, include_identity: bool = False) -> dict | None:
    res = subprocess.run(
        ["ps", "-p", str(pid), "-o", "pid=,ppid=,pgid=,stat=,comm="],
        capture_output=True,
        text=True,
        timeout=5,
    )
    out = res.stdout.strip()
    if res.returncode != 0 or not out:
        return None
    parts = out.split(None, 4)
    if len(parts) < 5:
        return None
    info = {
        "pid": int(parts[0]),
        "ppid": int(parts[1]),
        "pgid": int(parts[2]),
        "stat": parts[3],
        "comm": parts[4].strip(),
    }
    if include_identity:
        info["lstart"] = _ps_field(pid, "lstart")
        info["args"] = _ps_field(pid, "args")
    return info


def process_table() -> list[dict]:
    res = subprocess.run(["ps", "-axo", "pid=,ppid=,pgid=,stat=,comm="], capture_output=True, text=True, timeout=5)
    if res.returncode != 0:
        return []
    rows = []
    for line in res.stdout.splitlines():
        parts = line.split(None, 4)
        if len(parts) < 5:
            continue
        try:
            rows.append(
                {
                    "pid": int(parts[0]),
                    "ppid": int(parts[1]),
                    "pgid": int(parts[2]),
                    "stat": parts[3],
                    "comm": parts[4].strip(),
                }
            )
        except ValueError:
            continue
    return rows


def descendants_of(root_pid: int, *, include_identity: bool = False) -> list[dict]:
    by_ppid: dict[int, list[dict]] = {}
    for row in process_table():
        by_ppid.setdefault(row["ppid"], []).append(row)
    found = []
    queue = list(by_ppid.get(root_pid, []))
    seen = {root_pid}
    while queue:
        cur = queue.pop(0)
        if cur["pid"] in seen:
            continue
        seen.add(cur["pid"])
        if include_identity:
            enriched = ps_info(cur["pid"], include_identity=True)
            if enriched is not None:
                cur = enriched
        found.append(cur)
        queue.extend(by_ppid.get(cur["pid"], []))
    return found


def is_gone(pid: int) -> bool:
    try:
        os.kill(pid, 0)
        return False
    except ProcessLookupError:
        return ps_info(pid) is None
    except PermissionError:
        return False


def pgid_alive(pgid: int) -> bool:
    try:
        os.killpg(pgid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


def _verify_owned(cur: dict, expected: dict, root_pgid: int) -> None:
    if cur["pgid"] != root_pgid:
        raise RuntimeError(f"refusing to signal process outside owned pgid {root_pgid}: {cur}")
    if expected.get("lstart") and cur.get("lstart") != expected["lstart"]:
        raise RuntimeError(f"refusing to signal PID-reused process {cur}")
    if cur["comm"] != expected["comm"] or cur.get("args") != expected.get("args"):
        raise RuntimeError(f"refusing to signal mismatched process {cur}")


def reap_owned_pid(expected: dict, root_pgid: int) -> None:
    pid = expected["pid"]
    cur = ps_info(pid, include_identity=True)
    if cur is None:
        return
    _verify_owned(cur, expected, root_pgid)
    try:
        os.kill(pid, signal.SIGTERM)
    except ProcessLookupError:
        return
    deadline = time.monotonic() + 1.5
    while time.monotonic() < deadline:
        if is_gone(pid):
            return
        time.sleep(0.05)
    cur = ps_info(pid, include_identity=True)
    if cur is None:
        return
    _verify_owned(cur, expected, root_pgid)
    try:
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        return
    deadline = time.monotonic() + 1.0
    while time.monotonic() < deadline:
        if is_gone(pid):
            return
        time.sleep(0.05)


def cleanup_process_tree(proc: subprocess.Popen, tracked: list[dict]) -> None:
    extra = descendants_of(proc.pid, include_identity=True)
    if proc.poll() is None:
        try:
            os.killpg(proc.pid, signal.SIGTERM)
            proc.wait(timeout=3)
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.wait(timeout=3)
        except ProcessLookupError:
            pass
    seen: set[int] = set()
    for p in tracked + extra:
        pid = p["pid"]
        if pid in seen:
            continue
        seen.add(pid)
        reap_owned_pid(p, proc.pid)
    assert not pgid_alive(proc.pid), f"owned pgid {proc.pid} still alive after cleanup"


def invoke(cwd: Path, env: dict, *args, cmd_prefix: list[str] | None = None, check: bool = True) -> subprocess.CompletedProcess:
    prefix = cmd_prefix or HARNCTL_RAW
    res = subprocess.run(
        [*prefix, *args],
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        timeout=10,
        text=True,
    )
    if check:
        assert res.returncode == 0, (args, res.returncode, res.stderr, res.stdout)
    return res


def invoke_json(cwd: Path, env: dict, *args, cmd_prefix: list[str] | None = None) -> dict:
    last = None
    for _ in range(5):
        res = invoke(cwd, env, *args, cmd_prefix=cmd_prefix, check=False)
        last = res
        if res.returncode == 0:
            return json.loads(res.stdout)
        if "Resource temporarily unavailable" not in res.stderr:
            break
        time.sleep(0.1)
    raise AssertionError((args, last.returncode if last else None, last.stderr if last else None, last.stdout if last else None))


def read_trace_lines(trace_file: Path) -> list[str]:
    return [line for line in trace_file.read_text(encoding="utf-8").splitlines() if line.strip()]


def assert_new_receipt(trace_file: Path, prev_count: int, binding: str, outcome: str) -> None:
    lines = read_trace_lines(trace_file)
    added = [json.loads(line) for line in lines[prev_count:]]
    assert len(added) == 1, f"expected 1 receipt for {binding}, got {added}"
    expected = {
        "harness": "claude",
        "namespace": "runtime",
        "binding": binding,
        "implementation": "inspector",
        "outcome": outcome,
    }
    assert added[0] == expected, f"unexpected receipt for {binding}: {added[0]}"


@contextmanager
def managed_tui(project: Path, env: dict, sock: Path, extra_args: tuple[str, ...] = ()):
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
    args = [*HARNCTL_RAW, "cli", "launch", "--inspect-socket", str(sock), *extra_args]

    def attach() -> None:
        os.setsid()
        fcntl.ioctl(slave, termios.TIOCSCTTY, 0)

    proc = subprocess.Popen(
        args,
        cwd=project,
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
    tracked: list[dict] = []
    master_open = True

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

    try:
        deadline = time.monotonic() + READY_TIMEOUT_S
        prompt_marker = "❯".encode("utf-8")
        while time.monotonic() < deadline:
            assert proc.poll() is None, f"claude exited early: {proc.returncode}"
            with output_lock:
                has_prompt = prompt_marker in output
            if has_prompt and sock.exists():
                res = invoke(project, env, "runtime", "inspect", "draft", "--socket", str(sock), check=False)
                if res.returncode == 0:
                    break
            time.sleep(0.05)
        else:
            raise TimeoutError(f"target did not become ready (sock={sock})")

        tracked = descendants_of(proc.pid, include_identity=True)
        disc = invoke_json(project, env, "registry", "session", "discover", "--project", str(project), "--socket", str(sock))
        (row,) = [s for s in disc["result"]["sessions"] if s["pid"] == proc.pid]
        target = ["--socket", str(sock), "--instance", row["id"]]

        def close_master() -> None:
            nonlocal master_open
            if master_open:
                stop_drain.set()
                drainer.join(timeout=2)
                os.close(master)
                master_open = False

        yield proc, master, target, row["id"], close_master
    finally:
        stop_drain.set()
        drainer.join(timeout=2)
        if master_open:
            os.close(master)
        cleanup_process_tree(proc, tracked)


def wait_active(project: Path, env: dict, target: list[str], *, expected_active: bool, timeout: float = 10.0) -> dict:
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        last = invoke_json(project, env, "runtime", "inspect", "turn.active", *target)["result"]
        if last["active"] is expected_active:
            return last
        time.sleep(0.05)
    raise AssertionError(f"turn.active did not reach active={expected_active}: {last}")


def assert_all_actions_fail_closed(project: Path, env: dict, sock: Path, instance_args: list[str] = ()) -> None:
    cmds = [
        ("runtime", "send", "--socket", str(sock), *instance_args, "--text", "closed-send"),
        ("runtime", "queue", "submit", "--socket", str(sock), *instance_args, "--text", "closed-queue"),
        ("runtime", "turn", "steer", "--socket", str(sock), *instance_args, "--text", "closed-steer"),
        ("runtime", "turn", "cancel", "--socket", str(sock), *instance_args, "--generation", "1"),
    ]
    for args in cmds:
        res = invoke(project, env, *args, check=False)
        assert res.returncode != 0 and res.stdout == "", (args, res.returncode, res.stdout, res.stderr)


def verify_leftover_socket_unchanged(project: Path, env: dict, sock: Path) -> None:
    if sock.exists() or sock.is_symlink():
        st = sock.lstat()
        assert stat.S_ISSOCK(st.st_mode) and st.st_uid == os.geteuid(), st
        before = (st.st_ino, st.st_mode, st.st_mtime_ns)
        assert_all_actions_fail_closed(project, env, sock)
        st_after = sock.lstat()
        assert (st_after.st_ino, st_after.st_mode, st_after.st_mtime_ns) == before, "post-exit call mutated leftover socket"
    else:
        assert_all_actions_fail_closed(project, env, sock)


def verify_client_abrupt_termination(root: Path, project: Path, env: dict) -> None:
    """Verify abrupt SIGTERM/SIGKILL of action clients on a stalled socket leaves zero receipts or child processes."""
    stalled_sock = root / "stalled.sock"
    doomed_trace = root / "doomed-client.trace"
    doomed_trace.write_text("", encoding="utf-8")

    srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    srv.settimeout(5.0)
    srv.bind(str(stalled_sock))
    srv.listen(8)
    children: list[subprocess.Popen] = []
    try:
        action_cmds = [
            ["runtime", "send", "--socket", str(stalled_sock), "--text", "abort-send"],
            ["runtime", "queue", "submit", "--socket", str(stalled_sock), "--text", "abort-queue"],
            ["runtime", "turn", "steer", "--socket", str(stalled_sock), "--text", "abort-steer"],
            ["runtime", "turn", "cancel", "--socket", str(stalled_sock), "--generation", "1"],
        ]
        for sig in (signal.SIGTERM, signal.SIGKILL):
            for args in action_cmds:
                proc = subprocess.Popen(
                    [*harnctl_with_trace(doomed_trace), *args],
                    cwd=project,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                )
                children.append(proc)
                conn, _ = srv.accept()
                try:
                    proc.send_signal(sig)
                    rc = proc.wait(timeout=3)
                    assert rc == -sig, (args, sig, rc)
                    assert proc.stdout is not None and proc.stdout.read() == ""
                    assert doomed_trace.read_text(encoding="utf-8") == "", (args, sig)
                finally:
                    conn.close()
    finally:
        for child in children:
            if child.poll() is None:
                child.kill()
                child.wait(timeout=3)
            for pipe in (child.stdin, child.stdout, child.stderr):
                if pipe is not None and not pipe.closed:
                    pipe.close()
        srv.close()


def run_check() -> None:
    def _on_alarm(signum, frame):
        raise TimeoutError(f"cc_runtime_turn_actions exceeded {SCRIPT_DEADLINE_S}s deadline")

    signal.signal(signal.SIGALRM, _on_alarm)
    signal.alarm(SCRIPT_DEADLINE_S)
    try:
        with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-cu-") as tmp, TurnActionsServer() as srv:
            os.chmod(tmp, 0o700)
            root = Path(tmp).resolve()
            project = root / "project"
            home = root / "home"
            config = root / "config"
            tmp_dir = root / "tmp"
            for d in (project, home, config, tmp_dir):
                d.mkdir(mode=0o700)

            (config / ".claude.json").write_text(
                json.dumps(
                    {
                        "hasCompletedOnboarding": True,
                        "theme": "dark",
                        "lastOnboardingVersion": REVISION,
                        "projects": {str(project): {"hasTrustDialogAccepted": True}},
                    }
                ),
                encoding="utf-8",
            )
            trace_file = TRACE_ARG or (root / "trace.jsonl")
            if not trace_file.exists():
                trace_file.touch(mode=0o600)

            env = {
                "PATH": os.environ["PATH"],
                "HOME": str(home),
                "XDG_CONFIG_HOME": str(home),
                "XDG_CACHE_HOME": str(home),
                "TMPDIR": str(tmp_dir),
                "CLAUDE_CONFIG_DIR": str(config),
                "ANTHROPIC_AUTH_TOKEN": "local-test",
                "ANTHROPIC_BASE_URL": srv.base_url,
                "DISABLE_AUTOUPDATER": "1",
                "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
                "TERM": "xterm-256color",
            }

            sock1 = root / "s1.sock"
            assert_all_actions_fail_closed(project, env, sock1)
            assert snap(project) == {}

            with managed_tui(
                project,
                env,
                sock1,
                extra_args=("--", "--tools", "Bash", "--allowedTools", "Bash"),
            ) as (proc1, master1, target1, id1, _):
                assert invoke_json(project, env, "runtime", "inspect", "turn.active", *target1)["result"]["active"] is False
                assert invoke_json(project, env, "runtime", "inspect", "queue", *target1)["result"] == {"messages": []}
                assert invoke_json(project, env, "runtime", "inspect", "draft", *target1)["result"] == {"text": "", "cursor_offset": 0}

                # Idle negative guards must fail closed without starting a turn or mutating queue.
                for args in (
                    ("runtime", "queue", "submit", *target1, "--text", "idle-queue"),
                    ("runtime", "turn", "steer", *target1, "--text", "idle-steer"),
                    ("runtime", "turn", "cancel", *target1, "--generation", "1"),
                ):
                    assert invoke(project, env, *args, check=False).returncode != 0
                assert srv.snapshot_len() == 0

                # 1. Positive prompt.submit + prompt.queue with inspect queue & drain verification.
                req_idx1 = srv.snapshot_len()
                prev_n = len(read_trace_lines(trace_file))
                send_doc = invoke_json(
                    project,
                    env,
                    "runtime",
                    "send",
                    *target1,
                    "--text",
                    "cu-act-queue-hold",
                    cmd_prefix=harnctl_with_trace(trace_file),
                )
                assert send_doc["meta"] == {
                    "harness": "claude",
                    "namespace": "runtime",
                    "binding": "prompt.submit",
                    "implementation": "inspector",
                    "outcome": "dispatched",
                }, send_doc
                assert send_doc["result"] == {"accepted": True}, send_doc
                assert_new_receipt(trace_file, prev_n, "prompt.submit", "dispatched")
                assert srv.queue_entered.wait(timeout=8.0), "turn 1 did not reach loopback server"
                assert wait_active(project, env, target1, expected_active=True)["active"] is True
                assert invoke_json(project, env, "runtime", "inspect", "draft", *target1)["result"] == {"text": "", "cursor_offset": 0}

                # Busy guards: send fails while busy; mismatched queue length guard fails without mutating queue.
                assert invoke(project, env, "runtime", "send", *target1, "--text", "busy-reject", check=False).returncode != 0
                assert invoke(project, env, "runtime", "queue", "submit", *target1, "--text", "bad-len", "--expect-queue-length", "1", check=False).returncode != 0
                assert invoke_json(project, env, "runtime", "inspect", "queue", *target1)["result"] == {"messages": []}

                prev_n = len(read_trace_lines(trace_file))
                q_doc = invoke_json(
                    project,
                    env,
                    "runtime",
                    "queue",
                    "submit",
                    *target1,
                    "--text",
                    "cu-act-queued-msg",
                    cmd_prefix=harnctl_with_trace(trace_file),
                )
                assert q_doc["meta"] == {
                    "harness": "claude",
                    "namespace": "runtime",
                    "binding": "prompt.queue",
                    "implementation": "inspector",
                    "outcome": "queued",
                }, q_doc
                assert q_doc["result"] == {
                    "accepted": True,
                    "delivery": "queued",
                    "wait": True,
                    "queue_length": 1,
                }, q_doc
                assert_new_receipt(trace_file, prev_n, "prompt.queue", "queued")
                q_res = invoke_json(project, env, "runtime", "inspect", "queue", *target1)["result"]
                assert len(q_res["messages"]) == 1 and q_res["messages"][0]["text"] == "cu-act-queued-msg" and q_res["messages"][0]["wait"] is True, q_res
                assert invoke_json(project, env, "runtime", "inspect", "draft", *target1)["result"] == {"text": "", "cursor_offset": 0}

                srv.queue_release.set()
                deadline = time.monotonic() + 10.0
                while time.monotonic() < deadline:
                    reqs1 = srv.since(req_idx1)
                    if any("cu-act-queued-msg" in json.dumps(r.get("messages", [])) for r in reqs1):
                        if not invoke_json(project, env, "runtime", "inspect", "turn.active", *target1)["result"]["active"]:
                            break
                    time.sleep(0.05)
                reqs1 = srv.since(req_idx1)
                assert any("cu-act-queue-hold" in json.dumps(r.get("messages", [])) for r in reqs1), reqs1
                assert any("cu-act-queued-msg" in json.dumps(r.get("messages", [])) for r in reqs1), reqs1
                assert wait_active(project, env, target1, expected_active=False)["active"] is False
                assert invoke_json(project, env, "runtime", "inspect", "queue", *target1)["result"] == {"messages": []}
                assert invoke_json(project, env, "runtime", "inspect", "draft", *target1)["result"] == {"text": "", "cursor_offset": 0}

                # 2. Independent positive turn.steer verification via multi-step Bash tool turn.
                req_idx2 = srv.snapshot_len()
                invoke_json(project, env, "runtime", "send", *target1, "--text", "cu-act-steer-hold")
                assert srv.steer_entered.wait(timeout=8.0), "steer turn did not reach loopback server"
                steer_active = wait_active(project, env, target1, expected_active=True)
                steer_gen = steer_active["generation"]

                # Stale generation must fail closed.
                if steer_gen > 1:
                    assert invoke(project, env, "runtime", "turn", "steer", *target1, "--generation", str(steer_gen - 1), "--text", "stale", check=False).returncode != 0

                prev_n = len(read_trace_lines(trace_file))
                steer_doc = invoke_json(
                    project,
                    env,
                    "runtime",
                    "turn",
                    "steer",
                    *target1,
                    "--generation",
                    str(steer_gen),
                    "--text",
                    "cu-act-steered-msg",
                    cmd_prefix=harnctl_with_trace(trace_file),
                )
                assert steer_doc["meta"] == {
                    "harness": "claude",
                    "namespace": "runtime",
                    "binding": "turn.steer",
                    "implementation": "inspector",
                    "outcome": "dispatched",
                }, steer_doc
                assert steer_doc["result"] == {
                    "accepted": True,
                    "requested_delivery": "mid_turn",
                    "generation": steer_gen,
                    "wait": False,
                    "queue_length": 1,
                }, steer_doc
                assert_new_receipt(trace_file, prev_n, "turn.steer", "dispatched")
                assert invoke_json(project, env, "runtime", "inspect", "draft", *target1)["result"] == {"text": "", "cursor_offset": 0}

                srv.steer_release.set()
                deadline = time.monotonic() + 12.0
                while time.monotonic() < deadline:
                    reqs2 = srv.since(req_idx2)
                    if len(reqs2) >= 2 and not invoke_json(project, env, "runtime", "inspect", "turn.active", *target1)["result"]["active"]:
                        break
                    time.sleep(0.05)
                reqs2 = srv.since(req_idx2)
                assert len(reqs2) == 2, f"expected 2 requests for steered tool turn, got {len(reqs2)}"
                last_blocks = latest_user_msg(reqs2[1]).get("content", [])
                assert any(
                    isinstance(b, dict) and b.get("type") == "tool_result" and b.get("tool_use_id") == "toolu_cu_steer"
                    for b in last_blocks
                ), last_blocks
                assert any(
                    isinstance(b, dict) and b.get("type") == "text" and "cu-act-steered-msg" in b.get("text", "")
                    for b in last_blocks
                ), last_blocks
                reply2 = invoke_json(project, env, "runtime", "inspect", "reply", *target1)["result"]
                assert reply2["status"] == "completed" and reply2["text"] == "steered-done", reply2
                assert invoke_json(project, env, "runtime", "inspect", "queue", *target1)["result"] == {"messages": []}
                assert invoke_json(project, env, "runtime", "inspect", "draft", *target1)["result"] == {"text": "", "cursor_offset": 0}

                # 3. Independent positive turn.cancel verification + post-cancel usability.
                invoke_json(project, env, "runtime", "send", *target1, "--text", "cu-act-cancel-hold")
                assert srv.cancel_entered.wait(timeout=8.0), "cancel turn did not reach loopback server"
                cancel_active = wait_active(project, env, target1, expected_active=True)
                cancel_gen = cancel_active["generation"]

                # Wrong generation guard must fail closed without cancelling active turn.
                assert invoke(project, env, "runtime", "turn", "cancel", *target1, "--generation", str(cancel_gen + 99), check=False).returncode != 0
                assert invoke_json(project, env, "runtime", "inspect", "turn.active", *target1)["result"]["active"] is True

                prev_n = len(read_trace_lines(trace_file))
                cancel_doc = invoke_json(
                    project,
                    env,
                    "runtime",
                    "turn",
                    "cancel",
                    *target1,
                    "--generation",
                    str(cancel_gen),
                    cmd_prefix=harnctl_with_trace(trace_file),
                )
                assert cancel_doc["meta"] == {
                    "harness": "claude",
                    "namespace": "runtime",
                    "binding": "turn.cancel",
                    "implementation": "inspector",
                    "outcome": "confirmed",
                }, cancel_doc
                assert cancel_doc["result"]["interrupted"] is True, cancel_doc
                assert cancel_doc["result"]["generation"] == cancel_gen, cancel_doc
                assert cancel_doc["result"]["next_generation"] > cancel_gen, cancel_doc
                assert cancel_doc["result"]["last_turn_end"] == "stopped", cancel_doc
                assert_new_receipt(trace_file, prev_n, "turn.cancel", "confirmed")
                srv.cancel_release.set()

                after_cancel = wait_active(project, env, target1, expected_active=False)
                assert after_cancel["last_turn_end"] == "stopped", after_cancel
                assert invoke_json(project, env, "runtime", "inspect", "queue", *target1)["result"] == {"messages": []}
                # Native Claude restores an early-cancelled prompt into the composer draft; clear it if present.
                restored_draft = invoke_json(project, env, "runtime", "inspect", "draft", *target1)["result"]["text"]
                assert restored_draft in ("", "cu-act-cancel-hold"), repr(restored_draft)
                if restored_draft:
                    invoke_json(project, env, "runtime", "draft", "edit", *target1, "--expect", restored_draft, "--text", "")

                req_post = srv.snapshot_len()
                invoke_json(project, env, "runtime", "send", *target1, "--text", "cu-act-post-cancel")
                after_post = wait_active(project, env, target1, expected_active=False)
                assert after_post["last_turn_end"] == "completed", after_post
                assert any("cu-act-post-cancel" in json.dumps(r.get("messages", [])) for r in srv.since(req_post))

                # 4. Hold turn + queue on s1, verify concurrent sibling session in same project stays isolated.
                invoke_json(project, env, "runtime", "send", *target1, "--text", "cu-act-abrupt-hold")
                assert srv.abrupt_entered.wait(timeout=8.0), "abrupt hold turn did not reach loopback"
                wait_active(project, env, target1, expected_active=True)
                invoke_json(project, env, "runtime", "queue", "submit", *target1, "--text", "cu-act-abrupt-queued")
                q_abr = invoke_json(project, env, "runtime", "inspect", "queue", *target1)["result"]
                assert len(q_abr["messages"]) == 1 and q_abr["messages"][0]["text"] == "cu-act-abrupt-queued" and q_abr["messages"][0]["wait"] is True, q_abr

                sock_sib = root / "sib.sock"
                with managed_tui(project, env, sock_sib) as (proc_sib, master_sib, target_sib, id_sib, _):
                    assert invoke_json(project, env, "runtime", "inspect", "turn.active", *target_sib)["result"]["active"] is False
                    assert invoke_json(project, env, "runtime", "inspect", "queue", *target_sib)["result"] == {"messages": []}
                    assert invoke_json(project, env, "runtime", "inspect", "draft", *target_sib)["result"] == {"text": "", "cursor_offset": 0}

                    # Cross-instance mismatch fails closed in both directions.
                    assert_all_actions_fail_closed(project, env, sock1, ["--instance", id_sib])
                    assert_all_actions_fail_closed(project, env, sock_sib, ["--instance", id1])

                    req_sib = srv.snapshot_len()
                    invoke_json(project, env, "runtime", "send", *target_sib, "--text", "cu-act-sib-turn")
                    assert wait_active(project, env, target_sib, expected_active=False)["last_turn_end"] == "completed"
                    sib_reqs = srv.since(req_sib)
                    assert any("cu-act-sib-turn" in json.dumps(r.get("messages", [])) for r in sib_reqs), sib_reqs
                    assert not any("cu-act-abrupt-queued" in json.dumps(r.get("messages", [])) for r in sib_reqs), sib_reqs

                    os.write(master_sib, b"/exit\r")
                    assert proc_sib.wait(timeout=8) == 0

                # 5a. Abrupt SIGTERM of s1 mid-turn with queued message -> clean process death + post-exit fail-closed.
                os.kill(proc1.pid, signal.SIGTERM)
                assert proc1.wait(timeout=8) in (-signal.SIGTERM, 143)

            assert is_gone(proc1.pid)
            assert not descendants_of(proc1.pid)
            assert not pgid_alive(proc1.pid)
            verify_leftover_socket_unchanged(project, env, sock1)

            # 5b. Abrupt SIGKILL and PTY disconnect mid-turn + queued item -> zero survivors + fail-closed.
            for mode in ("sigkill", "disconnect"):
                srv.abrupt_entered.clear()
                srv.abrupt_release.clear()
                sock_m = root / f"{mode}.sock"
                with managed_tui(project, env, sock_m) as (proc_m, _, target_m, _, close_master_m):
                    invoke_json(project, env, "runtime", "send", *target_m, "--text", "cu-act-abrupt-hold")
                    assert srv.abrupt_entered.wait(timeout=8.0)
                    invoke_json(project, env, "runtime", "queue", "submit", *target_m, "--text", "cu-act-abrupt-queued")
                    if mode == "sigkill":
                        os.kill(proc_m.pid, signal.SIGKILL)
                        assert proc_m.wait(timeout=8) == -signal.SIGKILL
                    else:
                        close_master_m()
                        assert proc_m.wait(timeout=8) in (0, 129, -signal.SIGHUP)
                assert is_gone(proc_m.pid)
                assert not descendants_of(proc_m.pid)
                assert not pgid_alive(proc_m.pid)
                verify_leftover_socket_unchanged(project, env, sock_m)
                srv.abrupt_release.set()

            # 5c. Abrupt SIGTERM/SIGKILL of harnctl action clients on a stalled socket.
            verify_client_abrupt_termination(root, project, env)

            # 6. Hygiene & fresh launch in same home/config must inherit zero active turn, queue, or steer state.
            assert not (config / "settings.json").exists(), "turn actions persisted settings.json"
            assert snap(project) == {}
            assert srv.blocked_reqs == [], srv.blocked_reqs

            sock2 = root / "s2.sock"
            with managed_tui(project, env, sock2) as (proc2, master2, target2, _, _):
                a2 = invoke_json(project, env, "runtime", "inspect", "turn.active", *target2)["result"]
                assert a2["active"] is False and a2["submit_count"] == 0, a2
                assert invoke_json(project, env, "runtime", "inspect", "queue", *target2)["result"] == {"messages": []}
                assert invoke_json(project, env, "runtime", "inspect", "draft", *target2)["result"] == {"text": "", "cursor_offset": 0}

                req_fresh = srv.snapshot_len()
                invoke_json(project, env, "runtime", "send", *target2, "--text", "cu-act-fresh-turn")
                assert wait_active(project, env, target2, expected_active=False)["last_turn_end"] == "completed"
                fresh_reqs = srv.since(req_fresh)
                assert any("cu-act-fresh-turn" in json.dumps(r.get("messages", [])) for r in fresh_reqs), fresh_reqs
                assert not any(
                    marker in json.dumps(r.get("messages", []))
                    for r in fresh_reqs
                    for marker in ("cu-act-abrupt-queued", "cu-act-steered-msg", "cu-act-queued-msg")
                ), fresh_reqs

                os.write(master2, b"/exit\r")
                assert proc2.wait(timeout=8) == 0
    finally:
        signal.alarm(0)


run_check()
