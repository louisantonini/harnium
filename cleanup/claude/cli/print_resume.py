"""Cleanup check for cli.print and cli.print.stream --resume and --fork-session controls."""

MEMBERS = [
    "cli.print.resume",
    "cli.print.fork-session",
    "cli.print.stream.resume",
    "cli.print.stream.fork-session",
]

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
import uuid

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from filesystem_fixture import snapshot
from native_write_fixture import build_env, install_deadline, make_layout, run_bounded

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE_ARG = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None

SCRIPT_DEADLINE_S = 150
CMD_TIMEOUT_S = 25.0
REQ_TIMEOUT_S = 15.0
EXIT_TIMEOUT_S = 6.0
POST_RELEASE_OBSERVE_S = 1.0


def _ps_field(pid: int, field: str) -> str:
    res = subprocess.run(
        ["ps", "-p", str(pid), "-o", f"{field}="],
        capture_output=True,
        text=True,
        timeout=5,
    )
    return res.stdout.strip() if res.returncode == 0 else ""


def _process_table() -> list[dict]:
    res = subprocess.run(
        ["ps", "-axo", "pid=,ppid=,pgid=,stat=,comm="],
        capture_output=True,
        text=True,
        timeout=5,
    )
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


def _descendants_of(root_pid: int, *, include_identity: bool = False) -> list[dict]:
    by_ppid: dict[int, list[dict]] = {}
    for row in _process_table():
        by_ppid.setdefault(row["ppid"], []).append(row)
    found: list[dict] = []
    queue = list(by_ppid.get(root_pid, []))
    seen = {root_pid}
    while queue:
        cur = queue.pop(0)
        if cur["pid"] in seen:
            continue
        seen.add(cur["pid"])
        if include_identity:
            enriched = _ps_info(cur["pid"], include_identity=True)
            if enriched is not None:
                cur = enriched
        found.append(cur)
        queue.extend(by_ppid.get(cur["pid"], []))
    return found


def _ps_info(pid: int, *, include_identity: bool = False) -> dict | None:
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


def _is_gone(pid: int) -> bool:
    try:
        os.kill(pid, 0)
        alive = True
    except ProcessLookupError:
        alive = False
    except PermissionError:
        alive = True
    if alive:
        return False
    return _ps_info(pid) is None


def _reap_owned_pid(expected: dict) -> None:
    pid = expected["pid"]
    cur = _ps_info(pid, include_identity=True)
    if cur is None:
        return
    if not expected.get("lstart") or cur.get("lstart") != expected["lstart"]:
        return
    if cur["comm"] != expected["comm"]:
        return
    if expected.get("args") and cur.get("args") != expected["args"]:
        return
    for sig, wait_s in ((signal.SIGTERM, 1.0), (signal.SIGKILL, 0.5)):
        try:
            os.kill(pid, sig)
        except ProcessLookupError:
            return
        deadline = time.monotonic() + wait_s
        while time.monotonic() < deadline:
            if _is_gone(pid):
                return
            time.sleep(0.05)


class _ReusableThreadingHTTPServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


class LoopbackMessagesServer:
    """Loopback Anthropic Messages SSE + proxy sink with per-turn tokens and optional gating."""

    def __init__(self):
        self.lock = threading.Lock()
        self.messages_reqs: list[dict] = []
        self.blocked_reqs: list[tuple[str, str]] = []
        self.gate_token: str | None = None
        self.gated_arrived = threading.Event()
        self.gate_release = threading.Event()
        self.gate_release.set()
        self.post_gate_reqs: int = 0
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def do_CONNECT(self):
                with outer.lock:
                    outer.blocked_reqs.append(("CONNECT", self.path))
                self.send_response(500)
                self.end_headers()

            def do_GET(self):
                with outer.lock:
                    outer.blocked_reqs.append(("GET", self.path))
                self.send_response(500)
                self.end_headers()

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length)
                path = self.path.split("?")[0]
                if path == "/v1/messages/count_tokens":
                    resp = json.dumps({"input_tokens": 10}).encode("utf-8")
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(resp)))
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
                msg_blob = json.dumps(body.get("messages", []))
                with outer.lock:
                    idx = len(outer.messages_reqs) + 1
                    reply_token = f"loopback-reply-{idx}-{secrets.token_hex(4)}"
                    outer.messages_reqs.append({"idx": idx, "body": body, "reply": reply_token})
                    is_gated = outer.gate_token is not None and outer.gate_token in msg_blob
                    if is_gated:
                        outer.gated_arrived.set()
                    elif outer.gate_token is not None and outer.gated_arrived.is_set():
                        outer.post_gate_reqs += 1

                if is_gated:
                    outer.gate_release.wait(timeout=20.0)

                try:
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Cache-Control", "no-cache")
                    self.send_header("Connection", "close")
                    self.end_headers()

                    def emit(kind: str, **fields):
                        payload = json.dumps({"type": kind, **fields})
                        self.wfile.write(f"event: {kind}\ndata: {payload}\n\n".encode("utf-8"))
                        self.wfile.flush()

                    emit(
                        "message_start",
                        message={
                            "id": f"msg_local_{idx}",
                            "type": "message",
                            "role": "assistant",
                            "model": body.get("model", "claude-test"),
                            "content": [],
                            "usage": {"input_tokens": 9, "output_tokens": 0},
                        },
                    )
                    emit("content_block_start", index=0, content_block={"type": "text", "text": ""})
                    emit(
                        "content_block_delta",
                        index=0,
                        delta={"type": "text_delta", "text": reply_token},
                    )
                    emit("content_block_stop", index=0)
                    emit(
                        "message_delta",
                        delta={"stop_reason": "end_turn", "stop_sequence": None},
                        usage={"output_tokens": 3},
                    )
                    emit("message_stop")
                except (BrokenPipeError, ConnectionResetError, OSError):
                    pass

        self._server = _ReusableThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self._server.server_address[1]
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self.gate_release.set()
        self._server.shutdown()
        self._server.server_close()

    def snap(self) -> int:
        with self.lock:
            return len(self.messages_reqs)

    def since(self, start: int) -> list[dict]:
        with self.lock:
            return list(self.messages_reqs[start:])

    def arm_gate(self, token: str) -> None:
        with self.lock:
            self.gate_token = token
            self.post_gate_reqs = 0
            self.gated_arrived.clear()
            self.gate_release.clear()

    def disarm_gate(self) -> int:
        with self.lock:
            self.gate_token = None
            self.gate_release.set()
            return self.post_gate_reqs


def _assert_valid_uuid(value: str) -> None:
    parsed = uuid.UUID(value)
    assert str(parsed) == value, f"expected canonical UUID, got {value!r}"


def _transcript_map(config: Path) -> dict[str, Path]:
    projects = config / "projects"
    if not projects.exists():
        return {}
    return {p.stem: p for p in projects.rglob("*.jsonl")}


def _assert_scoped_delta(root: Path, before: dict, after: dict, *, allow_paths: set[str] | None = None) -> None:
    before_keys = set(before.keys())
    after_keys = set(after.keys())
    added = sorted(after_keys - before_keys)
    removed = sorted(before_keys - after_keys)
    changed = sorted(
        p
        for p in before_keys & after_keys
        if before[p] != after[p]
        and not (
            after[p][3] is None
            and before[p][3] is None
            and before[p][0] == after[p][0]
            and before[p][1] == after[p][1]
        )
    )
    assert not removed, f"unexpectedly removed paths: {removed}"
    for rel in added + changed:
        rel_str = str(rel)
        if allow_paths and rel_str in allow_paths:
            continue
        assert rel_str == ".claude" or rel_str.startswith(".claude/"), (
            f"write escaped scoped .claude/ path: {rel_str}"
        )


def _run_harnctl_tracked(
    cmd: list[str],
    *,
    cwd: Path,
    env: dict[str, str],
) -> subprocess.CompletedProcess:
    proc = subprocess.Popen(
        cmd,
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    tracked: list[dict] = []
    tracked_lock = threading.Lock()
    stop_sample = threading.Event()

    def _sample() -> None:
        while not stop_sample.is_set():
            kids = _descendants_of(proc.pid, include_identity=True)
            if kids:
                with tracked_lock:
                    tracked.extend(kids)
            stop_sample.wait(0.05)

    sampler = threading.Thread(target=_sample, daemon=True)
    sampler.start()
    try:
        stdout, stderr = proc.communicate(timeout=CMD_TIMEOUT_S)
        stop_sample.set()
        sampler.join(timeout=1.0)
        with tracked_lock:
            snapshot_tracked = list(tracked)
        seen_pids: set[int] = set()
        wait_dl = time.monotonic() + 2.0
        for row in snapshot_tracked:
            pid = row["pid"]
            if pid in seen_pids:
                continue
            seen_pids.add(pid)
            while not _is_gone(pid) and time.monotonic() < wait_dl:
                time.sleep(0.05)
            assert _is_gone(pid), f"descendant pid={pid} lingered after exit of {cmd}: {_ps_info(pid)}"
        return subprocess.CompletedProcess(cmd, proc.returncode, stdout, stderr)
    finally:
        stop_sample.set()
        sampler.join(timeout=1.0)
        extra = _descendants_of(proc.pid, include_identity=True)
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5.0)
        for pipe in (proc.stdin, proc.stdout, proc.stderr):
            if pipe is not None and not pipe.closed:
                pipe.close()
        with tracked_lock:
            all_rows = list(tracked) + extra
        seen_reap: set[int] = set()
        for row in all_rows:
            pid = row["pid"]
            if pid not in seen_reap:
                seen_reap.add(pid)
                _reap_owned_pid(row)


def _parse_print_output(mode: str, stdout: str) -> tuple[str, str]:
    if mode == "print":
        doc = json.loads(stdout)
        assert doc["meta"] == {
            "harness": "claude",
            "namespace": "cli",
            "binding": "cli.print",
            "implementation": "cli",
            "outcome": "dispatched",
        }, doc["meta"]
        res = doc["result"]
        assert res["format"] == "json", res
        assert res["is_error"] is False, res
        assert res["subtype"] == "success", res
        sid = res["session_id"]
        _assert_valid_uuid(sid)
        return sid, res["text"]

    lines = [json.loads(line) for line in stdout.splitlines() if line.strip()]
    assert lines, "expected stream-json NDJSON output"
    events = []
    for rec in lines:
        assert rec["meta"] == {
            "harness": "claude",
            "namespace": "cli",
            "binding": "cli.print.stream",
            "implementation": "cli",
            "outcome": "observed",
        }, rec["meta"]
        events.append(rec["result"])

    event_types = [e["type"] for e in events]
    assert "system" in event_types and "assistant" in event_types and event_types[-1] == "result", event_types
    sids = {e["session_id"] for e in events if e.get("session_id") is not None}
    assert len(sids) == 1, f"inconsistent stream session_id values: {sids}"
    sid = next(iter(sids))
    _assert_valid_uuid(sid)
    result_ev = events[-1]["event"]
    assert result_ev["is_error"] is False, result_ev
    assert result_ev["subtype"] == "success", result_ev
    return sid, result_ev["result"]


def _native_seed(project: Path, env: dict[str, str], srv: LoopbackMessagesServer, prompt: str) -> tuple[str, str]:
    """Seed a real session using native claude CLI directly (no harnctl / zero flag credit)."""
    snap_idx = srv.snap()
    proc = run_bounded(
        ["claude", "-p", "--output-format", "json", prompt],
        cwd=project,
        env=env,
        timeout=CMD_TIMEOUT_S,
    )
    assert proc.returncode == 0, (proc.returncode, proc.stderr, proc.stdout)
    payload = json.loads(proc.stdout)
    assert payload.get("is_error") is False, payload
    sid = payload["session_id"]
    _assert_valid_uuid(sid)
    reqs = srv.since(snap_idx)
    assert len(reqs) == 1, f"expected 1 loopback request for seed, got {len(reqs)}"
    assert prompt in json.dumps(reqs[0]["body"].get("messages", [])), reqs[0]
    assert payload["result"] == reqs[0]["reply"], (payload["result"], reqs[0]["reply"])
    return sid, reqs[0]["reply"]


def _verify_mode(mode: str, trace_file: Path) -> None:
    """Verify resume, fork-session, sibling/original preservation, and scoped paths for print or stream."""
    with tempfile.TemporaryDirectory(prefix=f"harnctl-cu-print-resume-{mode}-") as tmp, LoopbackMessagesServer() as srv:
        root = Path(tmp).resolve()
        home, config, project, tmpdir = make_layout(root)
        (project / "keep.txt").write_text("project-unchanged\n", encoding="utf-8")
        env = build_env(home, config, tmpdir, srv.port)
        proj_before = snapshot(project)

        # 1. Seed original and sibling sessions with native claude (no harnctl credit).
        orig_prompt = f"orig-seed-{mode}-{secrets.token_hex(4)}"
        sib_prompt = f"sib-seed-{mode}-{secrets.token_hex(4)}"
        orig_sid, orig_reply = _native_seed(project, env, srv, orig_prompt)
        sib_sid, sib_reply = _native_seed(project, env, srv, sib_prompt)
        assert sib_sid != orig_sid

        tmap0 = _transcript_map(config)
        assert set(tmap0.keys()) == {orig_sid, sib_sid}, tmap0
        orig_path = tmap0[orig_sid]
        sib_path = tmap0[sib_sid]
        assert orig_path.parent == sib_path.parent
        orig_bytes_0 = orig_path.read_bytes()
        sib_bytes_0 = sib_path.read_bytes()

        base_cmd = [str(BINARY), "claude", f"--trace={trace_file}", "cli", "print"]
        if mode == "stream":
            base_cmd.append("stream")

        # 2. Fork from orig_sid (--resume + --fork-session only; no other controls).
        snap_before_fork = snapshot(root)
        req_idx = srv.snap()
        fork_prompt = f"fork-turn-{mode}-{secrets.token_hex(4)}"
        fork_res = _run_harnctl_tracked(
            [*base_cmd, "--resume", orig_sid, "--fork-session", fork_prompt],
            cwd=project,
            env=env,
        )
        assert fork_res.returncode == 0 and fork_res.stderr == "", (
            fork_res.returncode,
            fork_res.stderr,
            fork_res.stdout,
        )
        fork_sid, fork_text = _parse_print_output(mode, fork_res.stdout)
        assert fork_sid != orig_sid and fork_sid != sib_sid, (fork_sid, orig_sid, sib_sid)

        fork_reqs = srv.since(req_idx)
        assert len(fork_reqs) == 1, fork_reqs
        assert fork_text == fork_reqs[0]["reply"], (fork_text, fork_reqs[0]["reply"])
        fork_msgs_blob = json.dumps(fork_reqs[0]["body"].get("messages", []))
        assert orig_prompt in fork_msgs_blob and orig_reply in fork_msgs_blob, fork_msgs_blob
        assert fork_prompt in fork_msgs_blob, fork_msgs_blob
        assert sib_prompt not in fork_msgs_blob and sib_reply not in fork_msgs_blob, fork_msgs_blob

        tmap1 = _transcript_map(config)
        assert set(tmap1.keys()) == {orig_sid, sib_sid, fork_sid}, tmap1
        fork_path = tmap1[fork_sid]
        assert fork_path.parent == orig_path.parent
        assert fork_prompt in fork_path.read_text(encoding="utf-8")
        assert orig_path.read_bytes() == orig_bytes_0, "original transcript mutated by --fork-session"
        assert sib_path.read_bytes() == sib_bytes_0, "sibling transcript mutated by --fork-session"
        fork_bytes_0 = fork_path.read_bytes()
        _assert_scoped_delta(root, snap_before_fork, snapshot(root))
        assert snapshot(project) == proj_before

        # 3. Resume orig_sid (--resume only; no other controls).
        snap_before_resume = snapshot(root)
        req_idx = srv.snap()
        resume_prompt = f"resume-turn-{mode}-{secrets.token_hex(4)}"
        resume_res = _run_harnctl_tracked(
            [*base_cmd, "--resume", orig_sid, resume_prompt],
            cwd=project,
            env=env,
        )
        assert resume_res.returncode == 0 and resume_res.stderr == "", (
            resume_res.returncode,
            resume_res.stderr,
            resume_res.stdout,
        )
        resumed_sid, resume_text = _parse_print_output(mode, resume_res.stdout)
        assert resumed_sid == orig_sid, (resumed_sid, orig_sid)

        resume_reqs = srv.since(req_idx)
        assert len(resume_reqs) == 1, resume_reqs
        assert resume_text == resume_reqs[0]["reply"], (resume_text, resume_reqs[0]["reply"])
        resume_msgs_blob = json.dumps(resume_reqs[0]["body"].get("messages", []))
        assert orig_prompt in resume_msgs_blob and orig_reply in resume_msgs_blob, resume_msgs_blob
        assert resume_prompt in resume_msgs_blob, resume_msgs_blob
        assert fork_prompt not in resume_msgs_blob and fork_reqs[0]["reply"] not in resume_msgs_blob
        assert sib_prompt not in resume_msgs_blob and sib_reply not in resume_msgs_blob

        tmap2 = _transcript_map(config)
        assert set(tmap2.keys()) == {orig_sid, sib_sid, fork_sid}, tmap2
        assert sib_path.read_bytes() == sib_bytes_0, "sibling transcript mutated by --resume"
        assert fork_path.read_bytes() == fork_bytes_0, "forked transcript mutated by resuming original"
        orig_bytes_after_resume = orig_path.read_bytes()
        assert orig_bytes_after_resume.startswith(orig_bytes_0) and orig_bytes_after_resume != orig_bytes_0
        assert resume_prompt in orig_path.read_text(encoding="utf-8")
        _assert_scoped_delta(root, snap_before_resume, snapshot(root))
        assert snapshot(project) == proj_before

        # 4. Resume the forked session (untraced) to confirm fork history diverges cleanly from resumed original.
        untraced_cmd = [str(BINARY), "claude", "cli", "print"]
        if mode == "stream":
            untraced_cmd.append("stream")
        snap_before_fork_res = snapshot(root)
        req_idx = srv.snap()
        fork_cont_prompt = f"fork-cont-{mode}-{secrets.token_hex(4)}"
        fork_cont = _run_harnctl_tracked(
            [*untraced_cmd, "--resume", fork_sid, fork_cont_prompt],
            cwd=project,
            env=env,
        )
        assert fork_cont.returncode == 0 and fork_cont.stderr == "", fork_cont.stderr
        fork_cont_sid, _ = _parse_print_output(mode, fork_cont.stdout)
        assert fork_cont_sid == fork_sid
        fork_cont_reqs = srv.since(req_idx)
        assert len(fork_cont_reqs) == 1
        fc_blob = json.dumps(fork_cont_reqs[0]["body"].get("messages", []))
        assert orig_prompt in fc_blob and orig_reply in fc_blob
        assert fork_prompt in fc_blob and fork_reqs[0]["reply"] in fc_blob
        assert fork_cont_prompt in fc_blob
        assert resume_prompt not in fc_blob and resume_reqs[0]["reply"] not in fc_blob
        assert sib_prompt not in fc_blob and sib_reply not in fc_blob
        assert orig_path.read_bytes() == orig_bytes_after_resume, "original mutated by resuming fork"
        assert sib_path.read_bytes() == sib_bytes_0, "sibling mutated by resuming fork"
        assert fork_path.read_bytes().startswith(fork_bytes_0) and fork_path.read_bytes() != fork_bytes_0
        fork_bytes_after_cont = fork_path.read_bytes()
        _assert_scoped_delta(root, snap_before_fork_res, snapshot(root))

        # 5. Fail-closed negative checks (untraced): --fork-session without --resume, and missing --resume UUID.
        snap_pre_neg = snapshot(root)
        req_pre_neg = srv.snap()
        bad_fork = _run_harnctl_tracked(
            [*untraced_cmd, "--fork-session", "orphan-fork-should-fail"],
            cwd=project,
            env=env,
        )
        assert bad_fork.returncode != 0 and bad_fork.stdout == "", (bad_fork.returncode, bad_fork.stdout)
        assert srv.snap() == req_pre_neg
        assert snapshot(root) == snap_pre_neg

        missing_sid = str(uuid.uuid4())
        bad_resume = _run_harnctl_tracked(
            [*untraced_cmd, "--resume", missing_sid, "missing-resume-should-fail"],
            cwd=project,
            env=env,
        )
        assert bad_resume.returncode != 0, (bad_resume.returncode, bad_resume.stdout, bad_resume.stderr)
        if mode == "print":
            assert bad_resume.stdout == "", bad_resume.stdout
        else:
            err_events = [json.loads(l)["result"] for l in bad_resume.stdout.splitlines() if l.strip()]
            assert len(err_events) == 1 and err_events[0]["type"] == "result", err_events
            assert err_events[0]["event"]["is_error"] is True, err_events[0]
            assert missing_sid in json.dumps(err_events[0]["event"].get("errors", [])), err_events[0]
        assert srv.snap() == req_pre_neg
        assert set(_transcript_map(config).keys()) == {orig_sid, sib_sid, fork_sid}
        assert orig_path.read_bytes() == orig_bytes_after_resume
        assert sib_path.read_bytes() == sib_bytes_0
        assert fork_path.read_bytes() == fork_bytes_after_cont

        # 6. Mid-flight interruption cleanup (untraced): SIGTERM on print --fork-session, stdout disconnect on stream --resume.
        snap_pre_abort = snapshot(root)
        abort_token = f"abort-gated-{mode}-{secrets.token_hex(4)}"
        srv.arm_gate(abort_token)
        abort_args = (
            ["--resume", orig_sid, "--fork-session", abort_token]
            if mode == "print"
            else ["--resume", orig_sid, abort_token]
        )
        abort_proc = subprocess.Popen(
            [*untraced_cmd, *abort_args],
            cwd=project,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        abort_tracked: list[dict] = []
        try:
            assert srv.gated_arrived.wait(timeout=REQ_TIMEOUT_S), f"{mode} abort: gated request did not arrive"
            wait_dl = time.monotonic() + 2.0
            while time.monotonic() < wait_dl:
                abort_tracked = _descendants_of(abort_proc.pid, include_identity=True)
                if any("claude" in p["comm"].lower() for p in abort_tracked):
                    break
                time.sleep(0.05)
            assert any("claude" in p["comm"].lower() for p in abort_tracked), abort_tracked

            if mode == "print":
                os.kill(abort_proc.pid, signal.SIGTERM)
            else:
                assert abort_proc.stdout is not None
                abort_proc.stdout.close()

            rc = abort_proc.wait(timeout=EXIT_TIMEOUT_S)
            assert rc != 0, f"{mode} abort: expected non-zero exit, got {rc}"

            gone_dl = time.monotonic() + EXIT_TIMEOUT_S
            while any(not _is_gone(p["pid"]) for p in abort_tracked) and time.monotonic() < gone_dl:
                time.sleep(0.05)
            survivors = [p for p in abort_tracked if not _is_gone(p["pid"])]
            assert not survivors, f"{mode} abort: child survived harnctl exit: {survivors}"

            post_reqs = srv.disarm_gate()
            time.sleep(POST_RELEASE_OBSERVE_S)
            assert post_reqs == 0 and srv.post_gate_reqs == 0, "orphaned API call after interruption"
        finally:
            srv.disarm_gate()
            extra = _descendants_of(abort_proc.pid, include_identity=True)
            if abort_proc.poll() is None:
                abort_proc.kill()
                abort_proc.wait(timeout=5.0)
            for pipe in (abort_proc.stdin, abort_proc.stdout, abort_proc.stderr):
                if pipe is not None and not pipe.closed:
                    pipe.close()
            seen_abort: set[int] = set()
            for row in abort_tracked + extra:
                pid = row["pid"]
                if pid not in seen_abort:
                    seen_abort.add(pid)
                    _reap_owned_pid(row)

        assert sib_path.read_bytes() == sib_bytes_0, "sibling mutated during mid-flight interruption"
        assert fork_path.read_bytes() == fork_bytes_after_cont, "fork mutated during mid-flight interruption"
        if mode == "print":
            assert orig_path.read_bytes() == orig_bytes_after_resume, (
                "original mutated during mid-flight --fork-session interruption"
            )
        _assert_scoped_delta(root, snap_pre_abort, snapshot(root))
        assert snapshot(project) == proj_before
        assert not srv.blocked_reqs, f"unexpected loopback/proxy requests: {srv.blocked_reqs}"


def _verify_trace_receipts(trace_file: Path) -> None:
    entries = [json.loads(line) for line in trace_file.read_text(encoding="utf-8").splitlines() if line.strip()]
    expected = [
        ("cli.print", "dispatched", ["cli.print.resume", "cli.print.fork-session"]),
        ("cli.print", "dispatched", ["cli.print.resume"]),
        ("cli.print.stream", "streamed", ["cli.print.stream.resume", "cli.print.stream.fork-session"]),
        ("cli.print.stream", "streamed", ["cli.print.stream.resume"]),
    ]
    assert len(entries) == len(expected), f"expected exact {len(expected)} receipts (no setup credit), got {entries}"
    seen_controls: set[str] = set()
    for entry, (binding, outcome, controls) in zip(entries, expected):
        assert entry.get("harness") == "claude", entry
        assert entry.get("namespace") == "cli", entry
        assert entry.get("binding") == binding, entry
        assert entry.get("implementation") == "cli", entry
        assert entry.get("outcome") == outcome, entry
        assert entry.get("controls") == controls, entry
        seen_controls.update(controls)
    assert seen_controls == set(MEMBERS), (seen_controls, MEMBERS)


def main() -> None:
    install_deadline(SCRIPT_DEADLINE_S)
    try:
        with tempfile.TemporaryDirectory(prefix="harnctl-cu-print-resume-trace-") as trace_tmp:
            trace_file = TRACE_ARG if TRACE_ARG is not None else Path(trace_tmp) / "trace.jsonl"
            if not trace_file.exists():
                trace_file.touch(mode=0o600)

            for mode in ("print", "stream"):
                _verify_mode(mode, trace_file)

            _verify_trace_receipts(trace_file)
    finally:
        signal.alarm(0)


if __name__ == "__main__":
    main()
