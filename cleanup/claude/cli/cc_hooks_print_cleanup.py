"""Cleanup verification for cli.print and cli.print.stream with hooks (--include-hook-events, --setting-sources)."""

MEMBERS = ["cli.print", "cli.print.stream", "cli.print.include-hook-events"]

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

from filesystem_fixture import snapshot

sys.dont_write_bytecode = True

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE_ARG = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None

SCRIPT_DEADLINE_S = 150
REQ_TIMEOUT_S = 15.0
EXIT_TIMEOUT_S = 6.0


def _ps_field(pid: int, field: str) -> str:
    res = subprocess.run(
        ["ps", "-p", str(pid), "-o", f"{field}="],
        capture_output=True,
        text=True,
        timeout=5,
    )
    return res.stdout.strip() if res.returncode == 0 else ""


def process_table() -> list[dict]:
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


def is_gone(pid: int) -> bool:
    return ps_info(pid) is None


def reap_verified(expected: dict) -> None:
    pid = expected["pid"]
    cur = ps_info(pid, include_identity=True)
    if cur is None:
        return
    if expected.get("lstart") and cur.get("lstart") != expected["lstart"]:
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
            if is_gone(pid):
                return
            time.sleep(0.05)


class _ReusableThreadingHTTPServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


class GatedPrintServer:
    """Loopback Anthropic Messages SSE server with optional gating and Read tool call."""

    def __init__(self, marker_path: Path):
        self.marker_path = marker_path
        self.lock = threading.Lock()
        self.requests: list[dict] = []
        self.other_reqs: list[str] = []
        self.req1_arrived = threading.Event()
        self.req2_arrived = threading.Event()
        self.release_req1 = threading.Event()
        self.release_req1.set()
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
                with outer.lock:
                    outer.requests.append(body)
                    idx = len(outer.requests)
                    if idx == 1:
                        outer.req1_arrived.set()
                    elif idx == 2:
                        outer.req2_arrived.set()

                if idx == 1:
                    outer.release_req1.wait(timeout=25.0)

                msg_blob = json.dumps(body.get("messages", []))
                want_read = "Read marker.txt" in msg_blob and "tool_result" not in msg_blob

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
                            "id": f"msg_{idx}",
                            "type": "message",
                            "role": "assistant",
                            "model": body.get("model", "claude-test"),
                            "content": [],
                            "usage": {"input_tokens": 12, "output_tokens": 0},
                        },
                    )
                    if want_read:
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
                            usage={"output_tokens": 8},
                        )
                    else:
                        emit("content_block_start", index=0, content_block={"type": "text", "text": ""})
                        emit("content_block_delta", index=0, delta={"type": "text_delta", "text": "print-hooks-ok"})
                        emit("content_block_stop", index=0)
                        emit(
                            "message_delta",
                            delta={"stop_reason": "end_turn", "stop_sequence": None},
                            usage={"output_tokens": 4},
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
        self.release_req1.set()
        self._server.shutdown()
        self._server.server_close()

    def snap(self) -> int:
        with self.lock:
            return len(self.requests)

    def since(self, idx: int) -> list[dict]:
        with self.lock:
            return list(self.requests[idx:])


def read_jsonl(path: Path) -> list[dict]:
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]


def make_env(root: Path, port: int, extra: dict | None = None) -> dict[str, str]:
    env = {
        "PATH": os.environ["PATH"],
        "HOME": str(root / "home"),
        "XDG_CONFIG_HOME": str(root / "home"),
        "XDG_CACHE_HOME": str(root / "home"),
        "TMPDIR": str(root / "tmp"),
        "CLAUDE_CONFIG_DIR": str(root / ".claude"),
        "ANTHROPIC_AUTH_TOKEN": "local-test-token",
        "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{port}",
        "DISABLE_AUTOUPDATER": "1",
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
    }
    if extra:
        env.update(extra)
    return env


def main() -> None:
    def _on_alarm(signum, frame):
        raise TimeoutError(f"cc_hooks_print_cleanup exceeded {SCRIPT_DEADLINE_S}s deadline")

    signal.signal(signal.SIGALRM, _on_alarm)
    signal.alarm(SCRIPT_DEADLINE_S)
    try:
        with tempfile.TemporaryDirectory(prefix="harnctl-cu-printhooks-") as tmp:
            root = Path(tmp).resolve()
            project = root / "project"
            project.mkdir()
            (root / "home").mkdir()
            (root / "tmp").mkdir()
            config = root / ".claude"
            config.mkdir()

            trace_file = TRACE_ARG if TRACE_ARG is not None else root / "trace.jsonl"
            if not trace_file.exists():
                trace_file.touch(mode=0o600)

            marker_file = project / "marker.txt"
            marker_token = f"READ_MARKER_{secrets.token_hex(4)}"
            marker_file.write_text(f"{marker_token}\n", encoding="utf-8")

            hook_log = root / "print_hooks.jsonl"
            hook_script = root / "print_hook.py"
            hook_script.write_text(
                f"""#!/usr/bin/env python3
import json, os, subprocess, sys, time
from pathlib import Path

event = json.load(sys.stdin)
name = event["hook_event_name"]
tag = os.environ.get("TEST_HOOK_TAG", "default")
pid_file = os.environ.get("TEST_HOLD_PIDFILE")
with Path({str(hook_log)!r}).open("a", encoding="utf-8") as fh:
    fh.write(json.dumps({{"tag": tag, "event": name, "sid": event.get("session_id")}}) + "\\n")
if pid_file and name == "UserPromptSubmit":
    child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(20)"])
    Path(pid_file).write_text(f"{{os.getpid()}} {{child.pid}}\\n", encoding="utf-8")
    time.sleep(20)
if name in ("SessionStart", "UserPromptSubmit", "PostToolUse"):
    print(json.dumps({{"hookSpecificOutput": {{"hookEventName": name, "additionalContext": f"{{tag}}_{{name}}"}}}}))
""",
                encoding="utf-8",
            )
            hook_script.chmod(0o700)

            proj_claude = project / ".claude"
            proj_claude.mkdir()
            proj_settings = proj_claude / "settings.json"
            proj_settings.write_text(
                json.dumps(
                    {
                        "hooks": {
                            ev: [{"hooks": [{"type": "command", "command": str(hook_script)}]}]
                            for ev in ("SessionStart", "UserPromptSubmit", "PostToolUse", "Stop", "SessionEnd")
                        }
                    }
                ),
                encoding="utf-8",
            )
            proj_settings_bytes = proj_settings.read_bytes()
            proj_before = snapshot(project)

            cli = [str(BINARY), "claude", f"--trace={trace_file}"]
            cli_notrace = [str(BINARY), "claude"]

            # 1. Normal cli.print.stream --include-hook-events --no-session-persistence with project hooks.
            tag1 = f"STREAM_NORM_{secrets.token_hex(4)}"
            with GatedPrintServer(marker_file) as srv:
                env1 = make_env(root, srv.port, {"TEST_HOOK_TAG": tag1})
                res_stream = subprocess.run(
                    [
                        *cli,
                        "cli",
                        "print",
                        "stream",
                        "--include-hook-events",
                        "--no-session-persistence",
                        "--tools",
                        "Read",
                        "--permission-mode",
                        "default",
                        "Read marker.txt",
                    ],
                    cwd=project,
                    env=env1,
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    text=True,
                    timeout=30,
                )
                assert res_stream.returncode == 0, (res_stream.returncode, res_stream.stderr)
                records = [json.loads(line) for line in res_stream.stdout.splitlines() if line.strip()]
                hook_events = [
                    r["result"]
                    for r in records
                    if r["result"]["type"] == "system" and r["result"]["subtype"] in ("hook_started", "hook_response")
                ]
                assert any(e["subtype"] == "hook_started" for e in hook_events), records
                assert any(e["subtype"] == "hook_response" for e in hook_events), records
                assert len(srv.requests) == 2, len(srv.requests)
                req1_blob = json.dumps(srv.requests[0]["messages"])
                req2_blob = json.dumps(srv.requests[1]["messages"])
                assert f"{tag1}_SessionStart" in req1_blob and f"{tag1}_UserPromptSubmit" in req1_blob
                assert f"{tag1}_PostToolUse" in req2_blob and marker_token in req2_blob
                assert snapshot(project) == proj_before
                assert proj_settings.read_bytes() == proj_settings_bytes
                assert not list((config / "projects").rglob("*.jsonl")) if (config / "projects").exists() else True

            # 2. --setting-sources "" suppresses project hooks on cli.print and cli.print.stream.
            hook_count_before_suppressed = len(read_jsonl(hook_log))
            with GatedPrintServer(marker_file) as srv:
                env_sup = make_env(root, srv.port, {"TEST_HOOK_TAG": "MUST_NOT_RUN"})
                res_sup_print = subprocess.run(
                    [*cli, "cli", "print", "--setting-sources", "", "--no-session-persistence", "plain-print"],
                    cwd=project,
                    env=env_sup,
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    text=True,
                    timeout=20,
                )
                assert res_sup_print.returncode == 0, res_sup_print.stderr
                res_sup_stream = subprocess.run(
                    [
                        *cli_notrace,
                        "cli",
                        "print",
                        "stream",
                        "--include-hook-events",
                        "--setting-sources",
                        "",
                        "--no-session-persistence",
                        "plain-stream",
                    ],
                    cwd=project,
                    env=env_sup,
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    text=True,
                    timeout=20,
                )
                assert res_sup_stream.returncode == 0, res_sup_stream.stderr
                stream_recs = [json.loads(l)["result"] for l in res_sup_stream.stdout.splitlines() if l.strip()]
                assert not any(
                    r["type"] == "system" and r["subtype"] in ("hook_started", "hook_response") for r in stream_recs
                ), stream_recs
                assert "MUST_NOT_RUN" not in json.dumps(srv.requests)
                assert len(read_jsonl(hook_log)) == hook_count_before_suppressed

            # 3. Abnormal exit (SIGTERM, SIGKILL, stdout_disconnect) while an active hook + child process is running.
            for loss_kind in ("SIGTERM", "SIGKILL", "stdout_disconnect"):
                pid_file = root / f"hold_{loss_kind}.pids"
                with GatedPrintServer(marker_file) as srv:
                    env_loss = make_env(
                        root,
                        srv.port,
                        {"TEST_HOOK_TAG": f"HOLD_{loss_kind}", "TEST_HOLD_PIDFILE": str(pid_file)},
                    )
                    proc = subprocess.Popen(
                        [
                            *cli_notrace,
                            "cli",
                            "print",
                            "stream",
                            "--include-hook-events",
                            "--no-session-persistence",
                            "hold-in-hook",
                        ],
                        cwd=project,
                        env=env_loss,
                        stdin=subprocess.DEVNULL,
                        stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE,
                        text=True,
                    )
                    tracked: list[dict] = []
                    try:
                        dl = time.monotonic() + 10.0
                        while time.monotonic() < dl and not pid_file.exists():
                            time.sleep(0.05)
                        assert pid_file.exists(), f"{loss_kind}: active hook did not start"
                        h_pid, c_pid = map(int, pid_file.read_text().split())
                        for p in [d["pid"] for d in descendants_of(proc.pid)] + [h_pid, c_pid]:
                            if info := ps_info(p, include_identity=True):
                                tracked.append(info)

                        if loss_kind == "SIGTERM":
                            os.kill(proc.pid, signal.SIGTERM)
                        elif loss_kind == "SIGKILL":
                            os.kill(proc.pid, signal.SIGKILL)
                        else:
                            assert proc.stdout is not None
                            proc.stdout.close()

                        rc = proc.wait(timeout=EXIT_TIMEOUT_S)
                        assert rc != 0, f"{loss_kind}: expected non-zero rc, got {rc}"

                        settle = time.monotonic() + 2.0
                        while time.monotonic() < settle and any(not is_gone(p["pid"]) for p in tracked):
                            time.sleep(0.05)
                        survivors = [p for p in tracked if not is_gone(p["pid"])]
                        assert not survivors, f"{loss_kind}: lingering claude/hook/child processes: {survivors}"
                        assert not srv.requests, f"{loss_kind}: request unexpectedly reached API after hook abort"
                    finally:
                        extra = [ps_info(d["pid"], include_identity=True) for d in descendants_of(proc.pid)]
                        if proc.poll() is None:
                            proc.kill()
                            proc.wait(timeout=5)
                        for pipe in (proc.stdin, proc.stdout, proc.stderr):
                            if pipe is not None and not pipe.closed:
                                pipe.close()
                        for info in tracked + [e for e in extra if e is not None]:
                            reap_verified(info)

            # 4. Concurrent sibling isolation: killing target with SIGKILL does not harm sibling in same project.
            sib_tag = f"SIB_{secrets.token_hex(4)}"
            tgt_tag = f"TGT_{secrets.token_hex(4)}"
            with GatedPrintServer(marker_file) as sib_srv, GatedPrintServer(marker_file) as tgt_srv:
                tgt_srv.release_req1.clear()
                sib_srv.release_req1.clear()
                sib_proc = subprocess.Popen(
                    [
                        *cli_notrace,
                        "cli",
                        "print",
                        "stream",
                        "--include-hook-events",
                        "--no-session-persistence",
                        "--setting-sources",
                        "",
                        "Read marker.txt",
                    ],
                    cwd=project,
                    env=make_env(root, sib_srv.port, {"TEST_HOOK_TAG": sib_tag}),
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                )
                tgt_proc = subprocess.Popen(
                    [
                        *cli_notrace,
                        "cli",
                        "print",
                        "stream",
                        "--include-hook-events",
                        "--no-session-persistence",
                        "Read marker.txt",
                    ],
                    cwd=project,
                    env=make_env(root, tgt_srv.port, {"TEST_HOOK_TAG": tgt_tag}),
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                )
                sib_tracked: list[dict] = []
                tgt_tracked: list[dict] = []
                try:
                    assert sib_srv.req1_arrived.wait(timeout=REQ_TIMEOUT_S)
                    assert tgt_srv.req1_arrived.wait(timeout=REQ_TIMEOUT_S)
                    sib_tracked = [
                        info for d in descendants_of(sib_proc.pid) if (info := ps_info(d["pid"], include_identity=True))
                    ]
                    tgt_tracked = [
                        info for d in descendants_of(tgt_proc.pid) if (info := ps_info(d["pid"], include_identity=True))
                    ]
                    os.kill(tgt_proc.pid, signal.SIGKILL)
                    assert tgt_proc.wait(timeout=EXIT_TIMEOUT_S) == -signal.SIGKILL
                    settle = time.monotonic() + 2.0
                    while time.monotonic() < settle and any(not is_gone(p["pid"]) for p in tgt_tracked):
                        time.sleep(0.05)
                    assert all(is_gone(p["pid"]) for p in tgt_tracked)
                    tgt_srv.release_req1.set()
                    assert not tgt_srv.req2_arrived.wait(timeout=0.5)

                    # Sibling finishes cleanly with zero target hook leakage.
                    assert sib_proc.poll() is None
                    sib_srv.release_req1.set()
                    sib_out, sib_err = sib_proc.communicate(timeout=20.0)
                    assert sib_proc.returncode == 0, sib_err
                    assert sib_srv.req2_arrived.is_set()
                    sib_blob = json.dumps(sib_srv.requests)
                    assert tgt_tag not in sib_blob and marker_token in sib_blob
                    assert "print-hooks-ok" in sib_out
                finally:
                    sib_srv.release_req1.set()
                    tgt_srv.release_req1.set()
                    for proc, trk in ((sib_proc, sib_tracked), (tgt_proc, tgt_tracked)):
                        if proc.poll() is None:
                            proc.kill()
                            proc.wait(timeout=5)
                        for pipe in (proc.stdin, proc.stdout, proc.stderr):
                            if pipe is not None and not pipe.closed:
                                pipe.close()
                        for info in trk:
                            reap_verified(info)

            # 5. Fresh cli.print with --setting-sources "" sees zero leaked hook markers and zero transcripts.
            with GatedPrintServer(marker_file) as srv:
                res_fresh = subprocess.run(
                    [*cli_notrace, "cli", "print", "--setting-sources", "", "--no-session-persistence", "fresh-check"],
                    cwd=project,
                    env=make_env(root, srv.port),
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    text=True,
                    timeout=20,
                )
                assert res_fresh.returncode == 0, res_fresh.stderr
                fresh_blob = json.dumps(srv.requests)
                for leaked in (tag1, tgt_tag, "HOLD_SIGTERM", "HOLD_SIGKILL", "HOLD_stdout_disconnect"):
                    assert leaked not in fresh_blob, f"leaked {leaked} into fresh cli.print"
            assert snapshot(project) == proj_before
            assert proj_settings.read_bytes() == proj_settings_bytes
            assert not list((config / "projects").rglob("*.jsonl")) if (config / "projects").exists() else True

            # 6. Verify trace receipts for cli.print, cli.print.stream, and cli.print.include-hook-events.
            entries = read_jsonl(trace_file)
            for binding, outcome in (("cli.print", "dispatched"), ("cli.print.stream", "streamed")):
                assert any(
                    e.get("harness") == "claude"
                    and e.get("namespace") == "cli"
                    and e.get("binding") == binding
                    and e.get("implementation") == "cli"
                    and e.get("outcome") == outcome
                    and (binding != "cli.print.stream" or "cli.print.include-hook-events" in e.get("controls", []))
                    for e in entries
                ), (binding, entries)
    finally:
        signal.alarm(0)


if __name__ == "__main__":
    main()
