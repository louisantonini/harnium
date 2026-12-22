"""Cleanup check for cli.print and cli.print.stream child lifetime on SIGTERM, SIGKILL, and downstream disconnect."""

MEMBERS = ["cli.print", "cli.print.stream"]

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import secrets
import signal
import subprocess
import sys
import tempfile
import threading
import time

sys.dont_write_bytecode = True

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE_ARG = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None

REQ1_TIMEOUT_S = 15.0
EXIT_TIMEOUT_S = 5.0
POST_RELEASE_OBSERVE_S = 1.5


def process_table() -> list[dict]:
    res = subprocess.run(
        ["ps", "-axo", "pid=,ppid=,pgid=,stat=,comm="],
        capture_output=True,
        text=True,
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


def descendants_of(root_pid: int) -> list[dict]:
    rows = process_table()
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


def ps_info(pid: int) -> dict | None:
    res = subprocess.run(
        ["ps", "-p", str(pid), "-o", "pid=,ppid=,pgid=,stat=,comm="],
        capture_output=True,
        text=True,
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


def is_gone(pid: int) -> bool:
    try:
        os.kill(pid, 0)
        alive = True
    except ProcessLookupError:
        alive = False
    except PermissionError:
        alive = True
    if alive:
        return False
    return ps_info(pid) is None


def reap_pid(pid: int) -> None:
    if is_gone(pid):
        return
    try:
        os.kill(pid, signal.SIGTERM)
    except ProcessLookupError:
        return
    deadline = time.monotonic() + 1.5
    while time.monotonic() < deadline:
        if is_gone(pid):
            return
        time.sleep(0.05)
    try:
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        return
    deadline = time.monotonic() + 0.5
    while time.monotonic() < deadline:
        if is_gone(pid):
            return
        time.sleep(0.05)


class _ReusableThreadingHTTPServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


class GatedMessagesServer:
    """Loopback Anthropic Messages SSE server that gates req #1 and emits a Read tool_use."""

    def __init__(self, marker_path: Path):
        self.marker_path = marker_path
        self.lock = threading.Lock()
        self.messages_reqs: list[dict] = []
        self.other_reqs: list[str] = []
        self.req1_arrived = threading.Event()
        self.req2_arrived = threading.Event()
        self.release_req1 = threading.Event()
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length)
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
                    with outer.lock:
                        outer.other_reqs.append(path)
                    self.send_response(404)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return

                body = json.loads(raw)
                now = time.monotonic()
                with outer.lock:
                    idx = len(outer.messages_reqs) + 1
                    outer.messages_reqs.append({"idx": idx, "t": now, "body": body})
                    if idx == 1:
                        outer.req1_arrived.set()
                    elif idx == 2:
                        outer.req2_arrived.set()

                if idx == 1:
                    outer.release_req1.wait(timeout=30.0)

                try:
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
                            "id": f"msg_local_{idx}",
                            "type": "message",
                            "role": "assistant",
                            "model": body.get("model", "claude-test"),
                            "content": [],
                            "usage": {"input_tokens": 15, "output_tokens": 0},
                        },
                    )
                    if idx == 1:
                        emit(
                            "content_block_start",
                            index=0,
                            content_block={
                                "type": "tool_use",
                                "id": "toolu_read_1",
                                "name": "Read",
                                "input": {},
                            },
                        )
                        emit(
                            "content_block_delta",
                            index=0,
                            delta={
                                "type": "input_json_delta",
                                "partial_json": json.dumps({"file_path": str(outer.marker_path)}),
                            },
                        )
                        emit("content_block_stop", index=0)
                        emit(
                            "message_delta",
                            delta={"stop_reason": "tool_use", "stop_sequence": None},
                            usage={"output_tokens": 12},
                        )
                    else:
                        emit("content_block_start", index=0, content_block={"type": "text", "text": ""})
                        emit(
                            "content_block_delta",
                            index=0,
                            delta={"type": "text_delta", "text": "local-second-turn-ok"},
                        )
                        emit("content_block_stop", index=0)
                        emit(
                            "message_delta",
                            delta={"stop_reason": "end_turn", "stop_sequence": None},
                            usage={"output_tokens": 6},
                        )
                    emit("message_stop")
                except (BrokenPipeError, ConnectionResetError, OSError):
                    pass

        self.server = _ReusableThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    @property
    def port(self) -> int:
        return self.server.server_port

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self.release_req1.set()
        self.server.shutdown()
        self.server.server_close()


def has_marker_tool_result(req_body: dict, expected_text: str) -> bool:
    for msg in req_body.get("messages", []):
        content = msg.get("content")
        if isinstance(content, list):
            for block in content:
                if isinstance(block, dict) and block.get("type") == "tool_result":
                    if expected_text in json.dumps(block):
                        return True
    return False


def build_cmd(mode: str, trace_file: Path | None) -> list[str]:
    cmd = [str(BINARY), "claude"]
    if trace_file is not None:
        cmd.append(f"--trace={trace_file}")
    cmd.extend(["cli", "print"])
    if mode == "stream":
        cmd.append("stream")
    cmd.extend(
        [
            "--no-session-persistence",
            "--tools",
            "Read",
            "--permission-mode",
            "default",
            "Read marker.txt",
        ]
    )
    return cmd


def make_env(root: Path, port: int) -> tuple[Path, Path, Path, dict[str, str]]:
    project = root / "project"
    project.mkdir(exist_ok=True)
    home = root / "home"
    home.mkdir(exist_ok=True)
    config = root / ".claude"
    config.mkdir(exist_ok=True)
    tmp_dir = root / "tmp"
    tmp_dir.mkdir(exist_ok=True)
    env = {
        "PATH": os.environ["PATH"],
        "HOME": str(home),
        "XDG_CONFIG_HOME": str(home),
        "XDG_CACHE_HOME": str(home),
        "TMPDIR": str(tmp_dir),
        "CLAUDE_CONFIG_DIR": str(config),
        "ANTHROPIC_AUTH_TOKEN": "local-test-token",
        "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{port}",
        "DISABLE_AUTOUPDATER": "1",
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
    }
    return project, config, tmp_dir, env


def wait_for_claude_descendants(harnctl_pid: int, timeout: float = 2.0) -> list[dict]:
    deadline = time.monotonic() + timeout
    last: list[dict] = []
    while time.monotonic() < deadline:
        last = descendants_of(harnctl_pid)
        claude_kids = [p for p in last if "claude" in p["comm"].lower()]
        if claude_kids and all(not p["stat"].startswith("Z") for p in last):
            return last
        time.sleep(0.05)
    raise AssertionError(f"expected live non-zombie claude descendant for harnctl pid={harnctl_pid}, got={last}")


def verify_normal_case(mode: str, trace_file: Path) -> None:
    marker_token = f"local-marker-{secrets.token_hex(6)}"
    with tempfile.TemporaryDirectory(prefix=f"harnctl-cu-{mode}-normal-") as tmp:
        root = Path(tmp).resolve()
        project, config, _, _ = make_env(root, 0)
        marker = project / "marker.txt"
        marker.write_text(f"{marker_token}\n", encoding="utf-8")

        with GatedMessagesServer(marker) as srv:
            _, _, _, env = make_env(root, srv.port)
            cmd = build_cmd(mode, trace_file)
            proc = subprocess.Popen(
                cmd,
                cwd=project,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            tracked: list[dict] = []
            try:
                assert srv.req1_arrived.wait(timeout=REQ1_TIMEOUT_S), f"{mode} normal: req1 did not arrive"
                tracked = wait_for_claude_descendants(proc.pid)
                srv.release_req1.set()

                stdout, stderr = proc.communicate(timeout=20.0)
                assert proc.returncode == 0, f"{mode} normal failed rc={proc.returncode}: stderr={stderr!r}"
                assert srv.req2_arrived.is_set() and len(srv.messages_reqs) == 2, (
                    f"{mode} normal: expected 2 requests, got {len(srv.messages_reqs)}"
                )
                assert has_marker_tool_result(srv.messages_reqs[1]["body"], marker_token), (
                    f"{mode} normal: req2 missing Read tool_result for {marker_token}"
                )

                if mode == "print":
                    doc = json.loads(stdout)
                    assert doc["meta"] == {
                        "harness": "claude",
                        "namespace": "cli",
                        "binding": "cli.print",
                        "implementation": "cli",
                        "outcome": "dispatched",
                    }, doc["meta"]
                    assert doc["result"]["is_error"] is False, doc["result"]
                    assert doc["result"]["text"] == "local-second-turn-ok", doc["result"]
                else:
                    lines = [json.loads(line) for line in stdout.splitlines() if line.strip()]
                    assert lines, f"{mode} normal: expected NDJSON output"
                    for rec in lines:
                        assert rec["meta"] == {
                            "harness": "claude",
                            "namespace": "cli",
                            "binding": "cli.print.stream",
                            "implementation": "cli",
                            "outcome": "observed",
                        }, rec["meta"]
                    last = lines[-1]["result"]
                    assert last["type"] == "result", last
                    assert last["event"]["is_error"] is False, last
                    assert last["event"]["result"] == "local-second-turn-ok", last

                deadline = time.monotonic() + 2.0
                while any(not is_gone(p["pid"]) for p in tracked) and time.monotonic() < deadline:
                    time.sleep(0.05)
                survivors = [ps_info(p["pid"]) for p in tracked if not is_gone(p["pid"])]
                assert not survivors, f"{mode} normal: child lingered after exit: {survivors}"

                proj_dir = config / "projects"
                assert not (proj_dir.exists() and list(proj_dir.rglob("*.jsonl"))), (
                    f"{mode} normal: unexpected persisted transcript"
                )
                assert not srv.other_reqs, f"{mode} normal: unexpected requests {srv.other_reqs}"
            finally:
                srv.release_req1.set()
                extra = descendants_of(proc.pid)
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)
                for pipe in (proc.stdin, proc.stdout, proc.stderr):
                    if pipe is not None and not pipe.closed:
                        pipe.close()
                for p in tracked + extra:
                    reap_pid(p["pid"])


def verify_loss_case(mode: str, loss_kind: str) -> None:
    """Verify loss via SIGTERM, SIGKILL, or downstream stdout disconnect."""
    marker_token = f"local-marker-{secrets.token_hex(6)}"
    with tempfile.TemporaryDirectory(prefix=f"harnctl-cu-{mode}-{loss_kind}-") as tmp:
        root = Path(tmp).resolve()
        project, config, _, _ = make_env(root, 0)
        marker = project / "marker.txt"
        marker.write_text(f"{marker_token}\n", encoding="utf-8")

        with GatedMessagesServer(marker) as srv:
            _, _, _, env = make_env(root, srv.port)
            # Do not pass the shared trace file on killed/disconnected invocations.
            cmd = build_cmd(mode, None)
            proc = subprocess.Popen(
                cmd,
                cwd=project,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            tracked: list[dict] = []
            try:
                assert srv.req1_arrived.wait(timeout=REQ1_TIMEOUT_S), (
                    f"{mode} {loss_kind}: req1 did not arrive"
                )
                tracked = wait_for_claude_descendants(proc.pid)

                if loss_kind == "SIGTERM":
                    os.kill(proc.pid, signal.SIGTERM)
                elif loss_kind == "SIGKILL":
                    os.kill(proc.pid, signal.SIGKILL)
                elif loss_kind == "stdout_disconnect":
                    assert proc.stdout is not None
                    proc.stdout.close()
                else:
                    raise ValueError(f"unknown loss_kind {loss_kind}")

                try:
                    rc = proc.wait(timeout=EXIT_TIMEOUT_S)
                except subprocess.TimeoutExpired as exc:
                    alive = [ps_info(p["pid"]) for p in tracked if not is_gone(p["pid"])]
                    raise AssertionError(
                        f"{mode} {loss_kind}: harnctl pid={proc.pid} did not exit within {EXIT_TIMEOUT_S}s; "
                        f"descendants={alive}"
                    ) from exc

                if loss_kind == "SIGKILL":
                    assert rc == -signal.SIGKILL, f"{mode} SIGKILL: expected -9, got {rc}"
                else:
                    assert rc != 0, f"{mode} {loss_kind}: expected non-zero exit, got {rc}"

                # Child PIDs must disappear before releasing the gated HTTP response.
                deadline = time.monotonic() + EXIT_TIMEOUT_S
                while any(not is_gone(p["pid"]) for p in tracked) and time.monotonic() < deadline:
                    time.sleep(0.05)
                survivors = [ps_info(p["pid"]) for p in tracked if not is_gone(p["pid"])]
                assert not survivors, (
                    f"{mode} {loss_kind}: descendant process survived harnctl exit before req1 release: {survivors}"
                )

                # Release req1 AFTER loss and prove no continued tools or second request occur.
                srv.release_req1.set()
                req2_arrived = srv.req2_arrived.wait(timeout=POST_RELEASE_OBSERVE_S)
                assert not req2_arrived and len(srv.messages_reqs) == 1, (
                    f"{mode} {loss_kind}: orphaned execution continued after loss! "
                    f"req_count={len(srv.messages_reqs)} req2_arrived={req2_arrived}"
                )
                post_survivors = [ps_info(p["pid"]) for p in tracked if not is_gone(p["pid"])]
                assert not post_survivors, (
                    f"{mode} {loss_kind}: tracked PID still present post-release: {post_survivors}"
                )
                proj_dir = config / "projects"
                assert not (proj_dir.exists() and list(proj_dir.rglob("*.jsonl"))), (
                    f"{mode} {loss_kind}: unexpected persisted transcript"
                )
            finally:
                srv.release_req1.set()
                extra = descendants_of(proc.pid)
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)
                for pipe in (proc.stdin, proc.stdout, proc.stderr):
                    if pipe is not None and not pipe.closed:
                        pipe.close()
                for p in tracked + extra:
                    reap_pid(p["pid"])


def verify_sibling_isolation(mode: str, loss_kind: str) -> None:
    """Killing or disconnecting one invocation must not harm a concurrent sibling in the same project."""
    sib_token = f"sibling-marker-{secrets.token_hex(6)}"
    tgt_token = f"target-marker-{secrets.token_hex(6)}"
    with tempfile.TemporaryDirectory(prefix=f"harnctl-cu-sib-{mode}-{loss_kind}-") as tmp:
        root = Path(tmp).resolve()
        project, _, _, _ = make_env(root, 0)
        sib_marker = project / "sib_marker.txt"
        tgt_marker = project / "tgt_marker.txt"
        sib_marker.write_text(f"{sib_token}\n", encoding="utf-8")
        tgt_marker.write_text(f"{tgt_token}\n", encoding="utf-8")

        with GatedMessagesServer(sib_marker) as sib_srv, GatedMessagesServer(tgt_marker) as tgt_srv:
            _, _, _, sib_env = make_env(root, sib_srv.port)
            _, _, _, tgt_env = make_env(root, tgt_srv.port)
            sib_proc = subprocess.Popen(
                build_cmd(mode, None),
                cwd=project,
                env=sib_env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            tgt_proc = subprocess.Popen(
                build_cmd(mode, None),
                cwd=project,
                env=tgt_env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            sib_tracked: list[dict] = []
            tgt_tracked: list[dict] = []
            try:
                assert sib_srv.req1_arrived.wait(timeout=REQ1_TIMEOUT_S)
                assert tgt_srv.req1_arrived.wait(timeout=REQ1_TIMEOUT_S)
                sib_tracked = wait_for_claude_descendants(sib_proc.pid)
                tgt_tracked = wait_for_claude_descendants(tgt_proc.pid)

                if loss_kind == "SIGTERM":
                    os.kill(tgt_proc.pid, signal.SIGTERM)
                elif loss_kind == "SIGKILL":
                    os.kill(tgt_proc.pid, signal.SIGKILL)
                else:
                    assert tgt_proc.stdout is not None
                    tgt_proc.stdout.close()

                tgt_rc = tgt_proc.wait(timeout=EXIT_TIMEOUT_S)
                assert tgt_rc != 0
                deadline = time.monotonic() + EXIT_TIMEOUT_S
                while any(not is_gone(p["pid"]) for p in tgt_tracked) and time.monotonic() < deadline:
                    time.sleep(0.05)
                assert not [p for p in tgt_tracked if not is_gone(p["pid"])]

                tgt_srv.release_req1.set()
                assert not tgt_srv.req2_arrived.wait(timeout=0.6)

                # Sibling must still be alive and complete cleanly.
                assert sib_proc.poll() is None, "sibling harnctl exited when target was stopped"
                assert all(not is_gone(p["pid"]) for p in sib_tracked), "sibling child died when target was stopped"
                sib_srv.release_req1.set()
                sib_out, sib_err = sib_proc.communicate(timeout=20.0)
                assert sib_proc.returncode == 0, sib_err
                assert sib_srv.req2_arrived.is_set()
                assert has_marker_tool_result(sib_srv.messages_reqs[1]["body"], sib_token)
                assert "local-second-turn-ok" in sib_out
            finally:
                sib_srv.release_req1.set()
                tgt_srv.release_req1.set()
                for proc, tracked in ((sib_proc, sib_tracked), (tgt_proc, tgt_tracked)):
                    extra = descendants_of(proc.pid)
                    if proc.poll() is None:
                        proc.kill()
                        proc.wait(timeout=5)
                    for pipe in (proc.stdin, proc.stdout, proc.stderr):
                        if pipe is not None and not pipe.closed:
                            pipe.close()
                    for p in tracked + extra:
                        reap_pid(p["pid"])


def verify_trace_receipts(trace_file: Path) -> None:
    entries = [json.loads(line) for line in trace_file.read_text(encoding="utf-8").splitlines() if line.strip()]
    expected = [
        {
            "harness": "claude",
            "namespace": "cli",
            "binding": "cli.print",
            "implementation": "cli",
            "outcome": "dispatched",
            "control": "cli.print.permission-mode",
        },
        {
            "harness": "claude",
            "namespace": "cli",
            "binding": "cli.print.stream",
            "implementation": "cli",
            "outcome": "streamed",
            "control": "cli.print.stream.permission-mode",
        },
    ]
    for exp in expected:
        matches = [
            e
            for e in entries
            if e.get("harness") == exp["harness"]
            and e.get("namespace") == exp["namespace"]
            and e.get("binding") == exp["binding"]
            and e.get("implementation") == exp["implementation"]
            and e.get("outcome") == exp["outcome"]
            and exp["control"] in e.get("controls", [])
        ]
        assert matches, f"missing expected receipt {exp} in {entries}"


def main() -> None:
    with tempfile.TemporaryDirectory(prefix="harnctl-cu-trace-") as trace_tmp:
        if TRACE_ARG is not None:
            trace_file = TRACE_ARG
        else:
            trace_file = Path(trace_tmp) / "trace.jsonl"
        if not trace_file.exists():
            trace_file.touch(mode=0o600)

        for mode in ("print", "stream"):
            verify_normal_case(mode, trace_file)
        verify_trace_receipts(trace_file)

        failures: list[str] = []
        for mode in ("print", "stream"):
            for loss_kind in ("SIGTERM", "SIGKILL", "stdout_disconnect"):
                try:
                    verify_loss_case(mode, loss_kind)
                except AssertionError as exc:
                    failures.append(f"[{mode}/{loss_kind}] {exc}")

        if not failures:
            verify_sibling_isolation("print", "SIGKILL")
            verify_sibling_isolation("stream", "stdout_disconnect")
        else:
            raise AssertionError("lifetime checks failed:\n" + "\n".join(failures))


if __name__ == "__main__":
    main()
