"""Read-only runtime inspect bindings leave no disk residue, API traffic, or state mutation."""

MEMBERS = [
    "account.usage",
    "actions",
    "approval",
    "context.usage",
    "draft",
    "effort",
    "model",
    "model.choices",
    "permission.mode",
    "question",
    "queue",
    "reply",
    "subagents",
    "subagents.details",
    "turn.active",
    "turn.status",
    "turn.stream",
]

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
import stat
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time

sys.dont_write_bytecode = True
from verification.fixtures.claude.fixture import binary
from verification.fixtures.claude.process_fixture import cleanup_process_tree, descendants_of, is_gone, pgid_alive, process_table, ps_info, reap_owned_pid

REVISION = os.environ["HARNCTL_TARGET_REVISION"]
TRACE_ARG = Path(sys.argv[2]).resolve(strict=True) if len(sys.argv) > 2 else None
HARNCTL_RAW = [str(binary), "claude"]
SCRIPT_DEADLINE_S = 90
READY_TIMEOUT_S = 20.0


def harnctl_with_trace(trace_path: Path) -> list[str]:
    return [str(binary), "claude", f"--trace={trace_path}"]


def snap(root: Path, *, include_sock: bool = False) -> dict[Path, tuple[int, str | bytes | None]]:
    out: dict[Path, tuple[int, str | bytes | None]] = {}
    for p in sorted(root.rglob("*")):
        if not include_sock and p.name.endswith(".sock"):
            continue
        st = p.lstat()
        if p.is_symlink():
            data: str | bytes | None = os.readlink(p)
        elif p.is_file():
            data = p.read_bytes()
        else:
            data = None
        out[p.relative_to(root)] = (st.st_mode, data)
    return out


def wait_settled(root: Path, timeout: float = 8.0) -> dict[Path, tuple[int, str | bytes | None]]:
    """Wait for native Claude background startup writes (e.g. plugin extraction) to settle."""
    prev = None
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            cur = snap(root)
        except FileNotFoundError:
            prev = None
            time.sleep(0.2)
            continue
        if prev is not None and cur == prev:
            return cur
        prev = cur
        time.sleep(0.35)
    raise TimeoutError("filesystem state did not settle after launch")


class LoopbackSink:
    """Isolated loopback HTTP server verifying read-only inspects trigger zero API/network traffic."""

    def __init__(self):
        self.lock = threading.Lock()
        self.requests: list[tuple[str, str]] = []
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def _reject(self, method: str) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                if length:
                    self.rfile.read(length)
                with outer.lock:
                    outer.requests.append((method, self.path))
                self.send_response(500)
                self.send_header("Content-Length", "0")
                self.send_header("Connection", "close")
                self.end_headers()

            def do_GET(self) -> None:
                self._reject("GET")

            def do_POST(self) -> None:
                self._reject("POST")

            def do_CONNECT(self) -> None:
                self._reject("CONNECT")

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    @property
    def base_url(self) -> str:
        return f"http://127.0.0.1:{self.server.server_port}"

    def snapshot_requests(self) -> list[tuple[str, str]]:
        with self.lock:
            return list(self.requests)

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=3)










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


@contextmanager
def managed_tui(project: Path, env: dict, sock: Path | None = None):
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
    args = [*HARNCTL_RAW, "cli", "launch"]
    if sock is not None:
        args.extend(["--inspect-socket", str(sock)])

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
            if has_prompt:
                if sock is None:
                    break
                if sock.exists():
                    res = invoke(project, env, "runtime", "inspect", "draft", "--socket", str(sock), check=False)
                    if res.returncode == 0:
                        break
            time.sleep(0.05)
        else:
            raise TimeoutError(f"target did not become ready (sock={sock})")

        tracked = descendants_of(proc.pid, include_identity=True)
        yield proc, master
    finally:
        stop_drain.set()
        drainer.join(timeout=2)
        if master_open:
            os.close(master)
        cleanup_process_tree(proc, tracked)


def read_trace_lines(trace_file: Path) -> list[str]:
    return [line for line in trace_file.read_text(encoding="utf-8").splitlines() if line.strip()]


def assert_new_receipt(trace_file: Path, prev_count: int, binding: str) -> None:
    lines = read_trace_lines(trace_file)
    added = [json.loads(line) for line in lines[prev_count:]]
    assert len(added) == 1, f"expected 1 receipt for {binding}, got {added}"
    expected = {
        "harness": "claude",
        "namespace": "runtime",
        "binding": binding,
        "implementation": "inspector",
        "outcome": "observed",
    }
    assert added[0] == expected, f"unexpected receipt for {binding}: {added[0]}"


def assert_inspect_result(binding: str, doc: dict) -> None:
    assert doc.get("meta") == {
        "harness": "claude",
        "namespace": "runtime",
        "binding": binding,
        "implementation": "inspector",
        "outcome": "observed",
    }, (binding, doc.get("meta"))
    res = doc["result"]
    assert isinstance(res, dict), (binding, res)

    if binding == "account.usage":
        assert res["allowance_status"] == "default", res
        assert res["details_observed"] is False, res
        assert res["status"] == "allowed" and res["status_known"] is True and res["turn_active"] is False, res
    elif binding == "actions":
        acts = res["actions"]
        assert isinstance(acts, list) and len(acts) > 0, res
        assert all(isinstance(a, str) and a.startswith("chat:") for a in acts), res
        assert "chat:submit" in acts and "chat:queueSubmit" in acts, res
    elif binding == "approval":
        assert res == {"pending": None}, res
    elif binding == "context.usage":
        assert res["token_status"] == "unavailable", res
        assert res["context_tokens"] is None and res["estimated_context_tokens"] is None, res
        assert res["observed_usage"] is None and res["turn_active"] is False, res
        assert res["compaction"]["compacted"] is False and res["compaction"]["compaction_count"] == 0, res
    elif binding == "draft":
        assert res == {"text": "", "cursor_offset": 0}, res
    elif binding == "effort":
        assert res["effective"] is None and res["source"] == "default", res
        assert res["session_effort_kind"] == "inherit" and res["turn_active"] is False, res
    elif binding == "model":
        assert res["effective"] is None and res["session_override"] is None, res
        assert res["source"] == "default" and res["turn_active"] is False, res
    elif binding == "model.choices":
        known = res["known_models"]
        assert isinstance(known, list) and len(known) > 0, res
        assert all(
            isinstance(m.get("alias"), str) and m["alias"]
            and isinstance(m.get("model_id"), str) and m["model_id"]
            and isinstance(m.get("family"), str) and m["family"]
            for m in known
        ), res
        assert res["restricted"] is False and res["active_model_source"] == "default", res
        assert res["turn_active"] is False and res["overlay_active"] is False, res
    elif binding == "permission.mode":
        assert isinstance(res["mode"], str) and res["mode"], res
        assert res["mode_known"] is True and res["mode_status"] == "known", res
        assert res["pending_approval_prompt"] is False and res["turn_active"] is False, res
        assert set(res["rule_counts"]) == {
            "allow",
            "deny",
            "ask",
            "additional_working_directories",
            "mcp_overrides",
        }, res
        assert set(res["rules"]) == {"allow", "deny", "ask"}, res
        assert isinstance(res["additional_working_directories"], dict), res
        assert isinstance(res["mcp_overrides"], dict), res
        assert res["sandbox_request"] is None, res
        assert isinstance(res["extra_context"], dict), res
        assert res["omitted_fields"] == [], res
    elif binding == "question":
        assert res == {"pending": False, "question": None}, res
    elif binding == "queue":
        assert res == {"messages": []}, res
    elif binding == "reply":
        assert res == {
            "status": "absent",
            "text": None,
            "message_id": None,
            "stop_reason": None,
            "turn_active": False,
            "turn_index": 0,
        }, res
    elif binding == "subagents":
        assert res == {"running": 0, "subagents": []}, res
    elif binding == "subagents.details":
        assert res == {
            "running": 0,
            "total": 0,
            "matched": 0,
            "counts": {"running": 0, "completed": 0, "failed": 0, "stopped": 0, "other": 0},
            "agents": [],
        }, res
    elif binding == "turn.active":
        assert res == {
            "active": False,
            "generation": 0,
            "interruptible": False,
            "submit_count": 0,
            "last_turn_end": None,
        }, res
    elif binding == "turn.status":
        assert res == {
            "query_active": False,
            "loading": False,
            "external_loading": False,
            "stop_wait_pending": False,
            "idle_compacting": False,
            "submit_count": 0,
            "prompt_marks": 0,
            "last_query_completion_time": 0,
            "last_turn_stop_time": 0,
            "last_turn_end": None,
            "next_step": None,
            "env_onboarding_offered": False,
            "has_abort_controller": False,
            "aborted": None,
            "generation": 0,
            "guard_active": False,
            "guard_running": False,
            "guard_status": "idle",
            "omitted_fields": [],
        }, res
    elif binding == "turn.stream":
        assert res == {
            "tool_uses": [],
            "thinking": None,
            "user_input_on_processing": None,
            "placeholder_origin": None,
            "following_prompts_on_processing": [],
            "placeholder_waited_in_queue": False,
            "tool_progress": [],
            "prompts_awaiting_model": [],
            "settled_reply": [],
            "omitted_fields": [],
        }, res
    else:
        raise AssertionError(f"unhandled binding {binding}")


def run_check() -> None:
    def _on_alarm(signum, frame):
        raise TimeoutError(f"cc_runtime_inspect exceeded {SCRIPT_DEADLINE_S}s deadline")

    signal.signal(signal.SIGALRM, _on_alarm)
    signal.alarm(SCRIPT_DEADLINE_S)
    try:
        with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-cu-") as tmp, LoopbackSink() as srv:
            os.chmod(tmp, 0o700)
            root = Path(tmp).resolve()
            project = root / "project"
            home = root / "home"
            config = root / "config"
            tmp_dir = root / "tmp"
            for d in (project, home, config, tmp_dir):
                d.mkdir(mode=0o700)
            sock = root / "i.sock"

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

            # 1. Pre-launch fail-closed check across all 17 bindings with zero disk writes or trace receipts.
            pre_launch = snap(root, include_sock=True)
            for op in MEMBERS:
                fail = invoke(project, env, "runtime", "inspect", op, "--socket", str(sock), check=False)
                assert fail.returncode != 0 and fail.stdout == "", (op, fail.returncode, fail.stdout, fail.stderr)
            assert snap(root, include_sock=True) == pre_launch
            assert srv.snapshot_requests() == []

            with managed_tui(project, env, sock=sock) as (proc, master):
                st_sock = sock.lstat()
                assert stat.S_ISSOCK(st_sock.st_mode) and st_sock.st_uid == os.geteuid(), st_sock

                disc = json.loads(
                    invoke(project, env, "registry", "session", "discover", "--project", str(project), "--socket", str(sock)).stdout
                )["result"]["sessions"]
                (row_target,) = [s for s in disc if s["pid"] == proc.pid]
                target = ["--socket", str(sock), "--instance", row_target["id"]]

                caps = json.loads(invoke(project, env, "bindings", *target).stdout)["result"]
                for op in MEMBERS:
                    assert caps["interfaces"]["runtime"][op]["available"] is True, (op, caps["interfaces"]["runtime"][op])

                # Wait for Claude's native startup writes (e.g. marketplace extraction) to settle before snapshotting.
                before_fs = wait_settled(root)
                assert snap(project) == {}

                # 2. Positive operation proof for all 17 bindings, verifying meta, result, trace, zero disk/API side effects.
                observed_before: dict[str, dict] = {}
                for op in MEMBERS:
                    prev_n = len(read_trace_lines(trace_file))
                    res = invoke(
                        project,
                        env,
                        "runtime",
                        "inspect",
                        op,
                        *target,
                        cmd_prefix=harnctl_with_trace(trace_file),
                    )
                    doc = json.loads(res.stdout)
                    assert_inspect_result(op, doc)
                    assert_new_receipt(trace_file, prev_n, op)
                    observed_before[op] = doc["result"]

                assert snap(root) == before_fs, "read-only inspect calls mutated filesystem state"
                assert not (config / "settings.json").exists(), "settings.json created by read-only inspect"
                assert srv.snapshot_requests() == [], f"read-only inspect triggered HTTP requests: {srv.snapshot_requests()}"
                assert proc.poll() is None, "claude exited during inspect"

                # 3. Error-path cleanup: mismatched --instance across all 17 bindings must fail closed with zero residue.
                for op in MEMBERS:
                    bad = invoke(
                        project,
                        env,
                        "runtime",
                        "inspect",
                        op,
                        "--socket",
                        str(sock),
                        "--instance",
                        "wrong-instance-id",
                        check=False,
                    )
                    assert bad.returncode != 0 and bad.stdout == "", (op, bad.returncode, bad.stdout, bad.stderr)
                assert snap(root) == before_fs, "failed inspect calls mutated filesystem state"
                assert srv.snapshot_requests() == []

                # 4. In-memory state invariant: re-inspecting core state matches baseline and TUI remains healthy.
                for op in ("draft", "model", "permission.mode", "turn.active", "turn.status", "queue", "reply"):
                    again = json.loads(invoke(project, env, "runtime", "inspect", op, *target).stdout)["result"]
                    assert again == observed_before[op], (op, observed_before[op], again)

                # 5. Concurrent uninstrumented sibling session remains unaffected and cross-instance access fails closed.
                with managed_tui(project, env, sock=None) as (proc_sib, master_sib):
                    disc_both = json.loads(
                        invoke(project, env, "registry", "session", "discover", "--project", str(project), "--socket", str(sock)).stdout
                    )["result"]["sessions"]
                    by_pid = {s["pid"]: s for s in disc_both}
                    assert {proc.pid, proc_sib.pid}.issubset(by_pid), by_pid
                    row_sib = by_pid[proc_sib.pid]
                    assert row_sib["attachment"]["available"] is False
                    for op in ("draft", "turn.active", "queue", "model"):
                        cross = invoke(
                            project,
                            env,
                            "runtime",
                            "inspect",
                            op,
                            "--socket",
                            str(sock),
                            "--instance",
                            row_sib["id"],
                            check=False,
                        )
                        assert cross.returncode != 0 and cross.stdout == "", (op, cross.stderr)
                    os.write(master_sib, b"/exit\r")
                    assert proc_sib.wait(timeout=8) == 0

                # 6. Clean target exit, zero owned process survivors, and post-exit fail-closed without mutating socket.
                os.write(master, b"/exit\r")
                assert proc.wait(timeout=8) == 0

            assert is_gone(proc.pid)
            assert not descendants_of(proc.pid)
            assert not pgid_alive(proc.pid)
            assert not (config / "settings.json").exists()
            assert snap(project) == {}

            disc_after = json.loads(
                invoke(project, env, "registry", "session", "discover", "--project", str(project)).stdout
            )["result"]["sessions"]
            assert disc_after == [], disc_after

            # On macOS arm64 Claude 2.1.332, target exit leaves an unreachable socket file (documented in CLEANUP.md).
            # Verify all 17 inspect bindings fail closed post-exit without mutating the leftover socket or disk state.
            if sock.exists() or sock.is_symlink():
                st_left = sock.lstat()
                assert stat.S_ISSOCK(st_left.st_mode) and st_left.st_uid == os.geteuid(), st_left
            post_exit_fs = snap(root, include_sock=True)
            for op in MEMBERS:
                post = invoke(project, env, "runtime", "inspect", op, "--socket", str(sock), check=False)
                assert post.returncode != 0 and post.stdout == "", (op, post.returncode, post.stdout, post.stderr)
            assert snap(root, include_sock=True) == post_exit_fs, "post-exit inspect mutated leftover socket or disk state"
            assert srv.snapshot_requests() == []
    finally:
        signal.alarm(0)


run_check()
