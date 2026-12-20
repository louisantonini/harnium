"""Cleanup verification for stream-json apply_flag_settings hook lifecycle, isolation, and persistence."""

MEMBERS = ["apply_flag_settings"]

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import queue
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
WAIT_TIMEOUT_S = 20.0
EXIT_TIMEOUT_S = 6.0


def _ps_field(pid: int, field: str) -> str:
    res = subprocess.run(
        ["ps", "-p", str(pid), "-o", f"{field}="],
        capture_output=True,
        text=True,
        timeout=5,
    )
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


class StreamJsonMessagesServer:
    """Loopback Anthropic Messages SSE server with optional gating and Read tool probe."""

    def __init__(self, marker_path: Path):
        self.marker_path = marker_path
        self.lock = threading.Lock()
        self.requests: list[dict] = []
        self.other_reqs: list[str] = []
        self.gate_prompt: str | None = None
        self.gate_arrived = threading.Event()
        self.gate_release = threading.Event()
        self.gate_release.set()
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
                msg_blob = json.dumps(body.get("messages", []))

                if outer.gate_prompt and outer.gate_prompt in msg_blob:
                    outer.gate_arrived.set()
                    outer.gate_release.wait(timeout=20.0)

                want_read = "tool-turn" in msg_blob and "tool_result" not in msg_blob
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
                            "usage": {"input_tokens": 10, "output_tokens": 0},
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
                        emit("content_block_delta", index=0, delta={"type": "text_delta", "text": "sj-ok"})
                        emit("content_block_stop", index=0)
                        emit(
                            "message_delta",
                            delta={"stop_reason": "end_turn", "stop_sequence": None},
                            usage={"output_tokens": 2},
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
            return len(self.requests)

    def since(self, idx: int) -> list[dict]:
        with self.lock:
            return list(self.requests[idx:])


class StreamJsonClient:
    """Managed native stream-json Claude client."""

    def __init__(
        self,
        cwd: Path,
        env: dict[str, str],
        *,
        extra_args: list[str] | None = None,
        expected_exit: int | tuple[int, ...] = 0,
    ):
        self.cwd = cwd
        self.env = env
        self.extra_args = extra_args or []
        self.expected_exit = (expected_exit,) if isinstance(expected_exit, int) else expected_exit
        self.proc: subprocess.Popen | None = None
        self.records: queue.Queue = queue.Queue()

    def __enter__(self):
        cmd = [
            "claude",
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            *self.extra_args,
        ]
        self.proc = subprocess.Popen(
            cmd,
            cwd=self.cwd,
            env=self.env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        threading.Thread(target=self._reader, daemon=True).start()
        return self

    def _reader(self):
        assert self.proc is not None and self.proc.stdout is not None
        for line in self.proc.stdout:
            line = line.strip()
            if line:
                self.records.put(json.loads(line))
        self.records.put(None)

    def send_user(self, text: str) -> None:
        assert self.proc is not None and self.proc.stdin is not None
        self.proc.stdin.write(json.dumps({"type": "user", "message": {"role": "user", "content": text}}) + "\n")
        self.proc.stdin.flush()

    def apply_settings(self, trace_file: Path | None, key: str, settings: dict) -> dict:
        assert self.proc is not None and self.proc.stdin is not None
        cmd = [str(BINARY), "claude"]
        if trace_file is not None:
            cmd.append(f"--trace={trace_file}")
        cmd.extend(["stream-json", "apply-flag-settings", key, json.dumps(settings)])
        subprocess.run(cmd, stdout=self.proc.stdin, env=self.env, cwd=self.cwd, check=True, timeout=10)
        return self.wait("control_response", key)

    def wait(self, kind: str, request_id: str | None = None) -> dict:
        while True:
            rec = self.records.get(timeout=WAIT_TIMEOUT_S)
            assert rec is not None, (kind, self.proc.poll() if self.proc else None)
            if rec.get("type") == kind:
                if request_id:
                    reply = rec["response"]
                    assert reply["request_id"] == request_id and reply["subtype"] == "success", rec
                    return reply
                return rec

    def turn(self, text: str, srv: StreamJsonMessagesServer) -> tuple[str, list[dict]]:
        idx = srv.snap()
        self.send_user(text)
        res = self.wait("result")
        assert res["subtype"] == "success", res
        reqs = srv.since(idx)
        assert reqs and text in json.dumps(reqs), reqs
        return res["session_id"], reqs

    def __exit__(self, exc_type, exc, tb):
        if self.proc is None:
            return
        try:
            if self.proc.poll() is None and self.proc.stdin is not None and not self.proc.stdin.closed:
                self.proc.stdin.close()
            if exc_type is None:
                rc = self.proc.wait(timeout=12.0)
                assert rc in self.expected_exit, f"expected exit in {self.expected_exit}, got {rc}"
        finally:
            if self.proc.poll() is None:
                self.proc.kill()
                self.proc.wait(timeout=5)
            for pipe in (self.proc.stdin, self.proc.stdout, self.proc.stderr):
                if pipe is not None and not pipe.closed:
                    pipe.close()


def read_jsonl(path: Path) -> list[dict]:
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]


def main() -> None:
    def _on_alarm(signum, frame):
        raise TimeoutError(f"cc_hooks_flag_settings exceeded {SCRIPT_DEADLINE_S}s deadline")

    signal.signal(signal.SIGALRM, _on_alarm)
    signal.alarm(SCRIPT_DEADLINE_S)
    try:
        with tempfile.TemporaryDirectory(prefix="harnctl-cu-sjhooks-") as tmp:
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
            marker_file.write_text("sj-marker-content\n", encoding="utf-8")

            hook_log = root / "sj_hooks.jsonl"
            multi_marker = f"SJ_MULTI_{secrets.token_hex(4)}"
            hook_script = root / "sj_hook.py"
            hook_script.write_text(
                f"""#!/usr/bin/env python3
import json, os, subprocess, sys, time
from pathlib import Path

event = json.load(sys.stdin)
name = event["hook_event_name"]
tag = os.environ.get("SJ_HOOK_TAG", {multi_marker!r})
pid_file = os.environ.get("SJ_HOLD_PIDFILE")
with Path({str(hook_log)!r}).open("a", encoding="utf-8") as fh:
    fh.write(json.dumps({{"tag": tag, "event": name, "sid": event.get("session_id")}}) + "\\n")
if pid_file and name == "UserPromptSubmit":
    child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(20)"])
    Path(pid_file).write_text(f"{{os.getpid()}} {{child.pid}}\\n", encoding="utf-8")
    time.sleep(20)
if name in ("UserPromptSubmit", "PostToolUse"):
    print(json.dumps({{"hookSpecificOutput": {{"hookEventName": name, "additionalContext": f"{{tag}}_{{name}}"}}}}))
""",
                encoding="utf-8",
            )
            hook_script.chmod(0o700)

            def make_env(port: int, extra: dict | None = None) -> dict[str, str]:
                env = {
                    "PATH": os.environ["PATH"],
                    "HOME": str(root / "home"),
                    "XDG_CONFIG_HOME": str(root / "home"),
                    "XDG_CACHE_HOME": str(root / "home"),
                    "TMPDIR": str(root / "tmp"),
                    "CLAUDE_CONFIG_DIR": str(config),
                    "ANTHROPIC_AUTH_TOKEN": "local-test",
                    "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{port}",
                    "DISABLE_AUTOUPDATER": "1",
                    "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
                }
                if extra:
                    env.update(extra)
                return env

            proj_before = snapshot(project)

            with StreamJsonMessagesServer(marker_file) as srv:
                env = make_env(srv.port)
                # 1. Multi-event hook installation + clearing + concurrent sibling isolation.
                with StreamJsonClient(project, env, extra_args=["--no-session-persistence"]) as sibling:
                    sibling.turn("sib-baseline", srv)

                    multi_settings = {
                        "hooks": {
                            ev: [{"hooks": [{"type": "command", "command": str(hook_script)}]}]
                            for ev in ("UserPromptSubmit", "PreToolUse", "PostToolUse", "Stop")
                        }
                    }
                    with StreamJsonClient(
                        project,
                        env,
                        extra_args=["--no-session-persistence", "--tools", "Read", "--allowedTools", "Read"],
                    ) as target:
                        target.apply_settings(trace_file, "install-multi", multi_settings)
                        _, reqs = target.turn("tool-turn", srv)
                        assert len(reqs) == 2, len(reqs)
                        assert f"{multi_marker}_UserPromptSubmit" in json.dumps(reqs[0]["messages"])
                        assert f"{multi_marker}_PostToolUse" in json.dumps(reqs[1]["messages"])
                        events_seen = [e["event"] for e in read_jsonl(hook_log)]
                        assert events_seen == ["UserPromptSubmit", "PreToolUse", "PostToolUse", "Stop"], events_seen

                        # Sibling must not receive target's flag hooks.
                        count_pre_sib = len(read_jsonl(hook_log))
                        _, sib_reqs = sibling.turn("sib-during-target", srv)
                        assert multi_marker not in json.dumps(sib_reqs)
                        assert len(read_jsonl(hook_log)) == count_pre_sib

                        # Clearing each hook event stops subsequent turns from firing those hooks.
                        target.apply_settings(
                            trace_file,
                            "clear-multi",
                            {"hooks": {ev: [] for ev in ("UserPromptSubmit", "PreToolUse", "PostToolUse", "Stop")}},
                        )
                        _, reqs_after_clear = target.turn("after-clear", srv)
                        assert len(read_jsonl(hook_log)) == count_pre_sib
                        assert f"{multi_marker}_UserPromptSubmit" not in json.dumps(reqs_after_clear[-1]["messages"][-1])

                    assert not list((project / ".claude").glob("settings*.json")) if (project / ".claude").exists() else True
                    assert not list(config.glob("settings*.json"))

                    # 2. SIGTERM while an active apply_flag_settings hook (+ child) is executing.
                    pid_file = root / "sj_term.pids"
                    tracked: list[dict] = []
                    with StreamJsonClient(
                        project,
                        make_env(srv.port, {"SJ_HOLD_PIDFILE": str(pid_file), "SJ_HOOK_TAG": "SJ_TERM"}),
                        extra_args=["--no-session-persistence"],
                        expected_exit=(-signal.SIGTERM, 143),
                    ) as term_target:
                        term_target.apply_settings(
                            None,
                            "install-term",
                            {"hooks": {"UserPromptSubmit": [{"hooks": [{"type": "command", "command": str(hook_script)}]}]}},
                        )
                        term_target.send_user("trigger-slow-hook")
                        dl = time.monotonic() + 10.0
                        while time.monotonic() < dl and not pid_file.exists():
                            time.sleep(0.05)
                        assert pid_file.exists(), "SIGTERM test hook never started"
                        h_pid, c_pid = map(int, pid_file.read_text().split())
                        for p in (h_pid, c_pid):
                            if info := ps_info(p, include_identity=True):
                                tracked.append(info)
                        term_target.proc.send_signal(signal.SIGTERM)
                    try:
                        settle = time.monotonic() + 2.0
                        while time.monotonic() < settle and any(not is_gone(p["pid"]) for p in tracked):
                            time.sleep(0.05)
                        survivors = [p for p in tracked if not is_gone(p["pid"])]
                        assert not survivors, f"abandoned hook/child survived stream-json SIGTERM: {survivors}"
                    finally:
                        for info in tracked:
                            reap_verified(info)

                    # 3. SIGKILL while gated on API turn after apply_flag_settings hook fired.
                    kill_marker = f"SJ_KILL_{secrets.token_hex(4)}"
                    srv.gate_prompt = "kill-gate-turn"
                    srv.gate_arrived.clear()
                    srv.gate_release.clear()
                    try:
                        with StreamJsonClient(
                            project,
                            make_env(srv.port, {"SJ_HOOK_TAG": kill_marker}),
                            extra_args=["--no-session-persistence"],
                            expected_exit=-signal.SIGKILL,
                        ) as kill_target:
                            kill_target.apply_settings(
                                None,
                                "install-kill",
                                {"hooks": {"UserPromptSubmit": [{"hooks": [{"type": "command", "command": str(hook_script)}]}]}},
                            )
                            kill_target.send_user("kill-gate-turn")
                            assert srv.gate_arrived.wait(timeout=15.0)
                            kill_target.proc.send_signal(signal.SIGKILL)
                    finally:
                        srv.gate_prompt = None
                        srv.gate_release.set()

                    _, sib_after_loss = sibling.turn("sib-after-loss", srv)
                    assert all(m not in json.dumps(sib_after_loss) for m in (multi_marker, "SJ_TERM", kill_marker))

                # 4. Intentional persistence vs non-persistence of flag-layer hooks across --resume.
                persist_tag = f"SJ_PERSIST_{secrets.token_hex(4)}"
                with StreamJsonClient(
                    project,
                    make_env(srv.port, {"SJ_HOOK_TAG": persist_tag}),
                ) as seed_client:
                    seed_client.apply_settings(
                        trace_file,
                        "install-persist",
                        {"hooks": {"UserPromptSubmit": [{"hooks": [{"type": "command", "command": str(hook_script)}]}]}},
                    )
                    seed_sid, seed_reqs = seed_client.turn("sj-seed-turn", srv)
                    assert f"{persist_tag}_UserPromptSubmit" in json.dumps(seed_reqs)

                tmap = {p.stem: p for p in (config / "projects").glob("*/*.jsonl")}
                assert seed_sid in tmap, tmap
                count_pre_resume = len(read_jsonl(hook_log))

                with StreamJsonClient(
                    project,
                    env,
                    extra_args=["--resume", seed_sid],
                ) as resumed_client:
                    _, resumed_reqs = resumed_client.turn("sj-resumed-turn", srv)
                    assert len(read_jsonl(hook_log)) == count_pre_resume
                    resumed_blob = json.dumps(resumed_reqs[-1]["messages"])
                    assert "sj-seed-turn" in resumed_blob and "sj-resumed-turn" in resumed_blob
                    assert resumed_blob.count(f"{persist_tag}_UserPromptSubmit") == 1, resumed_blob

                # 5. Fresh unresumed client has zero hook markers and zero hook invocations.
                with StreamJsonClient(project, env, extra_args=["--no-session-persistence"]) as fresh:
                    _, fresh_reqs = fresh.turn("sj-fresh-turn", srv)
                    fresh_blob = json.dumps(fresh_reqs)
                    for leaked in (multi_marker, "SJ_TERM", kill_marker, persist_tag):
                        assert leaked not in fresh_blob, f"leaked {leaked} into fresh stream-json client"
                assert len(read_jsonl(hook_log)) == count_pre_resume

            assert snapshot(project) == proj_before
            assert not list(config.glob("settings*.json"))
            assert not srv.other_reqs, f"unexpected endpoints: {srv.other_reqs}"

            # 6. Verify trace receipts for stream-json apply_flag_settings.
            receipts = read_jsonl(trace_file)
            assert {
                "harness": "claude",
                "namespace": "stream-json",
                "binding": "apply_flag_settings",
                "implementation": "stream-json",
                "outcome": "streamed",
            } in receipts, receipts
    finally:
        signal.alarm(0)


if __name__ == "__main__":
    main()
