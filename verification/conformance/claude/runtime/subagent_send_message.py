"""Disposable Claude conformance check for native runtime subagent.send-message."""

MEMBERS = ["subagent.send-message"]

import errno
import fcntl
import json
import os
from pathlib import Path
import pty
import queue
import re
import select
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.dont_write_bytecode = True
from verification.fixtures.claude.fixture import harnctl

JSON_OUTCOMES = {"submit": {"dispatched", "confirmed"}, "queue": {"queued"}}
MARKER_RE = re.compile(r"(?:NATIVE|TUI|SJ|DENY|RES)_[A-Z0-9_]+")
REPLY_RE = re.compile(r"ACK_[A-Z0-9_]+")


def _reply_for(marker: str) -> str:
    return "ACK_" + marker.split("_", 1)[1]


def _classify_role(msgs: list) -> str:
    if not msgs:
        return "unknown"
    first = json.dumps(msgs[0].get("content", ""))
    for prefix, role in (
        ("tui-spawn-fg", "tui_parent"),
        ("sj-spawn-", "sj_parent"),
        ("tui-fg-init", "tui_fg"),
        ("tui-bg-init", "tui_bg"),
        ("tui-sib-init", "tui_sib"),
        ("sj-fg-init", "sj_fg"),
        ("sj-bg-init", "sj_bg"),
        ("sj-bgmid-init", "sj_bg_mid"),
        ("sj-sib-init", "sj_sib"),
    ):
        if prefix in first:
            return role
    return "unknown"


def _agent_block(tid: str, desc: str, prompt: str, *, bg: bool) -> tuple[str, str, dict]:
    return (
        tid,
        "Agent",
        dict(description=desc, prompt=prompt, subagent_type="general-purpose", run_in_background=bg),
    )


class SubagentMessagesServer:
    """Isolated loopback Messages SSE provider for TUI and headless subagent delivery checks."""

    def __init__(self):
        self.lock = threading.Lock()
        self.requests: list[dict] = []
        self.events: dict[str, threading.Event] = {}
        self.parent_notif_events: dict[str, threading.Event] = {}
        self.held_entered = {r: threading.Event() for r in ("tui_bg", "tui_sib", "sj_bg", "sj_bg_mid", "sj_sib")}
        self.held_release = {r: threading.Event() for r in self.held_entered}
        outer = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def _emit(self, kind: str, **fields) -> None:
                self.wfile.write(f"event: {kind}\ndata: {json.dumps(dict(type=kind, **fields))}\n\n".encode())
                self.wfile.flush()

            def _emit_text(self, text: str) -> None:
                self._emit("content_block_start", index=0, content_block=dict(type="text", text=""))
                self._emit("content_block_delta", index=0, delta=dict(type="text_delta", text=text))
                self._emit("content_block_stop", index=0)
                self._emit("message_delta", delta=dict(stop_reason="end_turn", stop_sequence=None), usage=dict(output_tokens=2))
                self._emit("message_stop")

            def _emit_tools(self, blocks: list[tuple[str, str, dict]]) -> None:
                for i, (tid, name, payload) in enumerate(blocks):
                    self._emit("content_block_start", index=i, content_block=dict(type="tool_use", id=tid, name=name, input={}))
                    self._emit("content_block_delta", index=i, delta=dict(type="input_json_delta", partial_json=json.dumps(payload)))
                    self._emit("content_block_stop", index=i)
                self._emit("message_delta", delta=dict(stop_reason="tool_use", stop_sequence=None), usage=dict(output_tokens=2))
                self._emit("message_stop")

            def do_POST(self) -> None:
                path = self.path.split("?", 1)[0]
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length) if length else b"{}"
                if path == "/v1/messages/count_tokens":
                    payload = json.dumps({"input_tokens": 8}).encode()
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(payload)))
                    self.end_headers()
                    self.wfile.write(payload)
                    return
                if path != "/v1/messages":
                    self.send_response(404)
                    self.end_headers()
                    return

                body = json.loads(raw)
                msgs = body.get("messages", [])
                role = _classify_role(msgs)
                last_asst = max((i for i, m in enumerate(msgs) if m.get("role") == "assistant"), default=-1)
                tail_json = json.dumps(msgs[last_asst + 1 :])
                full_json = json.dumps(msgs)
                markers = MARKER_RE.findall(tail_json)
                parent_replies = REPLY_RE.findall(tail_json) if role in ("tui_parent", "sj_parent") else []

                with outer.lock:
                    idx = len(outer.requests)
                    outer.requests.append(dict(idx=idx, role=role, msg_count=len(msgs), tail_json=tail_json, full_json=full_json, markers=markers))
                    for m in markers:
                        outer.events.setdefault(m, threading.Event()).set()
                    for r in parent_replies:
                        outer.parent_notif_events.setdefault(r, threading.Event()).set()

                try:
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.end_headers()
                    self._emit(
                        "message_start",
                        message=dict(id=f"msg_sm_{idx}", type="message", role="assistant",
                                     model=body.get("model", "claude-sonnet-4-6"), content=[], usage=dict(input_tokens=10, output_tokens=0)),
                    )
                    if role == "tui_parent" and "tool_result" not in tail_json:
                        if "tui-spawn-fg" in tail_json:
                            self._emit_tools([_agent_block("toolu_tui_fg", "tui-fg-worker", "tui-fg-init", bg=False)])
                        elif "tui-spawn-bg-sib" in tail_json:
                            self._emit_tools([
                                _agent_block("toolu_tui_bg", "tui-bg-worker", "tui-bg-init", bg=True),
                                _agent_block("toolu_tui_sib", "tui-sib-worker", "tui-sib-init", bg=True),
                            ])
                        elif m := re.search(r"tui-native-send:([A-Za-z0-9_-]+):([A-Za-z0-9_]+)", tail_json):
                            self._emit_tools([(f"toolu_sm_{m.group(2)}", "SendMessage", dict(to=m.group(1), message=m.group(2), summary="baseline"))])
                        else:
                            self._emit_text("TUI_PARENT_OK")
                    elif role == "sj_parent" and "tool_result" not in tail_json:
                        if "sj-spawn-fg" in tail_json:
                            self._emit_tools([_agent_block("toolu_sj_fg_only", "sj-fg-worker", "sj-fg-init", bg=False)])
                        elif "sj-spawn-all" in tail_json:
                            self._emit_tools([
                                _agent_block("toolu_sj_fg", "sj-fg-worker", "sj-fg-init", bg=False),
                                _agent_block("toolu_sj_bg", "sj-bg-worker", "sj-bg-init", bg=True),
                                _agent_block("toolu_sj_bgmid", "sj-bgmid-worker", "sj-bgmid-init", bg=True),
                                _agent_block("toolu_sj_sib", "sj-sib-worker", "sj-sib-init", bg=True),
                            ])
                        elif m := re.search(r"sj-native-send:([A-Za-z0-9_-]+):([A-Za-z0-9_]+)", tail_json):
                            self._emit_tools([(f"toolu_sm_{m.group(2)}", "SendMessage", dict(to=m.group(1), message=m.group(2), summary="baseline"))])
                        elif "sj-parent-visibility" in tail_json:
                            self._emit_text("SJ_VISIBILITY_OK")
                        else:
                            self._emit_text("SJ_PARENT_OK")
                    elif role == "sj_bg_mid":
                        if last_asst < 0:
                            outer.held_entered["sj_bg_mid"].set()
                            outer.held_release["sj_bg_mid"].wait(timeout=20)
                            self._emit_tools([("toolu_glob_mid", "Glob", dict(pattern="*"))])
                        else:
                            self._emit_text(_reply_for(markers[-1]) if markers else "sj_bg_mid_NO_MARKER")
                    elif role in ("tui_fg", "sj_fg", "tui_bg", "sj_bg", "tui_sib", "sj_sib"):
                        if last_asst < 0:
                            if role in outer.held_entered:
                                outer.held_entered[role].set()
                                outer.held_release[role].wait(timeout=20)
                            self._emit_text(f"{role}_INITIAL_DONE")
                        else:
                            self._emit_text(_reply_for(markers[-1]) if markers else f"{role}_NO_MARKER")
                    else:
                        self._emit_text("PARENT_OK")
                except (BrokenPipeError, ConnectionResetError):
                    pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    @property
    def port(self) -> int:
        return self.server.server_port

    def release_all(self) -> None:
        for ev in self.held_release.values():
            ev.set()

    def reset_sj_events(self) -> None:
        for k in ("sj_bg", "sj_bg_mid", "sj_sib"):
            self.held_entered[k].clear()
            self.held_release[k].clear()

    def request_count(self) -> int:
        with self.lock:
            return len(self.requests)

    def marker_requests(self, marker: str, start: int = 0) -> list[dict]:
        with self.lock:
            return [r for r in self.requests[start:] if marker in r["markers"]]

    def wait_for_marker(self, marker: str, timeout: float = 15.0) -> list[dict]:
        with self.lock:
            ev = self.events.setdefault(marker, threading.Event())
        assert ev.wait(timeout=timeout), f"timed out waiting for marker {marker}"
        return self.marker_requests(marker)

    def wait_for_parent_notif(self, marker: str, timeout: float = 15.0) -> None:
        key = _reply_for(marker)
        with self.lock:
            ev = self.parent_notif_events.setdefault(key, threading.Event())
        if not ev.wait(timeout=timeout):
            with self.lock:
                summary = [(r["idx"], r["role"], r["msg_count"], r["tail_json"][-400:]) for r in self.requests[-4:]]
            raise AssertionError(f"timed out waiting for parent notif for {marker} ({key}); recent={summary}")

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self.release_all()
        self.server.shutdown()
        self.server.server_close()


def _make_env(root: Path, port: int, *, settings: dict | None = None) -> tuple[Path, Path, Path, dict]:
    home, cfg, proj, sock_dir = root / "home", root / "config", root / "project", root / "sock"
    for d in (home, cfg, proj, sock_dir):
        d.mkdir(mode=0o700)
    (proj / "sample.txt").write_text("sample\n")
    (cfg / ".claude.json").write_text(json.dumps(dict(
        hasCompletedOnboarding=True,
        theme="dark",
        lastOnboardingVersion=os.environ.get("HARNCTL_TARGET_REVISION", "2.1.332"),
        projects={str(proj): dict(hasTrustDialogAccepted=True)},
    )))
    if settings is not None:
        (cfg / "settings.json").write_text(json.dumps(settings))
    env = dict(
        PATH=os.environ["PATH"], HOME=str(home), TMPDIR=str(home), CLAUDE_CONFIG_DIR=str(cfg),
        ANTHROPIC_AUTH_TOKEN="local-test", ANTHROPIC_BASE_URL=f"http://127.0.0.1:{port}",
        DISABLE_AUTOUPDATER="1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
        GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL="/dev/null", TERM="xterm-256color",
    )
    return cfg, proj, sock_dir, env


def _assert_no_leak(marker: str, proc: subprocess.CompletedProcess, trace_file: Path) -> None:
    if len(marker.strip()) < 8:
        return
    assert marker not in proc.stdout and marker not in proc.stderr, "raw text leaked"
    if trace_file.exists():
        assert marker not in trace_file.read_text(), "raw text leaked to trace"


def _run(base_cmd: list[str], args: list[str], *, cwd: Path, env: dict, timeout: float = 15.0) -> subprocess.CompletedProcess:
    return subprocess.run([*base_cmd, *args], cwd=cwd, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=timeout)


def _send_sm(
    base_cmd: list[str], *, sock: Path, sid: str, agent: str, text: str, cwd: Path, env: dict, instance: str | None = None
) -> subprocess.CompletedProcess:
    args = ["runtime", "subagent", "send-message", "--socket", str(sock), "--session", sid, "--agent", agent, "--text", text]
    if instance is not None:
        args.extend(["--instance", instance])
    return _run(base_cmd, args, cwd=cwd, env=env)


def _assert_accepted(
    proc: subprocess.CompletedProcess, *, agent_id: str, impl_id: str, allowed_outcomes: set[str], marker: str, trace_file: Path
) -> None:
    assert proc.returncode == 0, (proc.returncode, proc.stderr, proc.stdout[:300])
    _assert_no_leak(marker, proc, trace_file)
    doc = json.loads(proc.stdout)
    meta, result = doc["meta"], doc["result"]
    assert meta["harness"] == "claude" and meta["namespace"] == "runtime" and meta["binding"] == "subagent.send-message", meta
    assert meta["implementation"] == impl_id and meta["outcome"] in allowed_outcomes, meta
    assert result["accepted"] is True and result["agent_id"] == agent_id, result
    assert "delivered" not in result and not any("deliver" in k.lower() and result[k] is True for k in result), result


def _assert_rejected(
    base_cmd: list[str], args: list[str], *, cwd: Path, env: dict, marker: str, trace_file: Path, srv: SubagentMessagesServer | None = None
) -> None:
    req_before = srv.request_count() if srv is not None else 0
    proc = _run(base_cmd, args, cwd=cwd, env=env)
    assert proc.returncode != 0 and not proc.stdout, (args, proc.returncode, proc.stdout, proc.stderr)
    _assert_no_leak(marker, proc, trace_file)
    if srv is not None:
        assert srv.request_count() == req_before, (args, srv.requests[req_before:])


def _find_child(cfg: Path, sid: str, token: str) -> str:
    for path in sorted(cfg.rglob(f"*{sid}/subagents/agent-*.jsonl")):
        if token in path.read_text():
            return path.stem.removeprefix("agent-")
    raise AssertionError(f"missing child transcript for {sid} / {token}")


def _read_jsonl(cfg: Path, name: str) -> list[dict]:
    matches = list(cfg.rglob(name))
    assert len(matches) == 1, (name, matches)
    return [json.loads(line) for line in matches[0].read_text().splitlines() if line.strip()]


def _wait_jsonl(cfg: Path, name: str, pred, timeout: float = 5.0) -> list[dict]:
    deadline = time.monotonic() + timeout
    rows: list[dict] = []
    while time.monotonic() < deadline:
        rows = _read_jsonl(cfg, name)
        if pred(rows):
            return rows
        time.sleep(0.05)
    raise AssertionError(f"timed out waiting for predicate on {name}; last_types={[r.get('type') for r in rows[-6:]]}")


def _start_headless(base_cmd: list[str], sock: Path, cwd: Path, env: dict, extra_args: tuple[str, ...] = ()):
    proc = subprocess.Popen(
        [*base_cmd, "cli", "launch", "--inspect-socket", str(sock), "--",
         "-p", *extra_args, "--input-format", "stream-json", "--output-format", "stream-json",
         "--verbose", "--tools", "Agent,SendMessage,Glob", "--allowedTools", "Agent,Glob"],
        cwd=cwd, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
    )
    q: queue.Queue = queue.Queue()
    events: list[dict] = []

    def _read() -> None:
        assert proc.stdout is not None
        for line in proc.stdout:
            if line := line.strip():
                try:
                    ev = json.loads(line)
                except json.JSONDecodeError:
                    ev = {"raw": line}
                q.put(ev)
        q.put(None)

    threading.Thread(target=_read, daemon=True).start()

    def send_msg(obj: dict) -> None:
        assert proc.stdin is not None
        proc.stdin.write(json.dumps(obj) + "\n")
        proc.stdin.flush()

    def wait_event(pred, *, since: int = 0, timeout: float = 15.0) -> tuple[dict, list[dict]]:
        for idx in range(since, len(events)):
            if pred(events[idx]):
                return events[idx], events[since:]
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            try:
                item = q.get(timeout=max(0.05, deadline - time.monotonic()))
            except queue.Empty:
                continue
            if item is None:
                break
            events.append(item)
            if pred(item):
                return item, events[since:]
        raise AssertionError(f"timed out waiting for stream-json event; recent={events[-6:]}")

    send_msg({"type": "control_request", "request_id": "init_1", "request": {"subtype": "initialize"}})
    init_resp, _ = wait_event(lambda e: e.get("type") == "control_response" and e.get("response", {}).get("request_id") == "init_1")
    assert init_resp["response"]["subtype"] == "success", init_resp
    return proc, send_msg, wait_event, events


def _close_headless(proc: subprocess.Popen) -> None:
    if proc.stdin and not proc.stdin.closed:
        proc.stdin.close()
    if proc.poll() is None:
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.terminate()
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=3)


def _run_interactive(base_cmd: list[str], trace_file: Path, srv: SubagentMessagesServer, impl_id: str, allowed_outcomes: set[str]) -> tuple[str, str]:
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-sm-tui-") as tmp:
        os.chmod(tmp, 0o700)
        cfg, proj, sock_dir, env = _make_env(Path(tmp).resolve(), srv.port)
        sock = sock_dir / "tui.sock"
        master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
        stop_drain = threading.Event()
        proc = None

        def _drain() -> None:
            while not stop_drain.is_set():
                try:
                    if not select.select([master], [], [], 0.05)[0]:
                        continue
                    if not os.read(master, 8192):
                        break
                except OSError as exc:
                    if exc.errno in (errno.EIO, errno.EBADF):
                        break
                    raise

        try:
            proc = subprocess.Popen(
                [*base_cmd, "cli", "launch", "--inspect-socket", str(sock), "--", "--permission-mode", "acceptEdits"],
                cwd=proj, env=env, stdin=slave, stdout=slave, stderr=slave, start_new_session=True,
            )
            os.close(slave)
            slave = -1
            threading.Thread(target=_drain, daemon=True).start()

            def inspect_rt(op: str):
                r = _run(base_cmd, ["runtime", "inspect", op, "--socket", str(sock)], cwd=proj, env=env)
                assert r.returncode == 0, (op, r.stderr)
                return json.loads(r.stdout)["result"]

            def wait_draft(expected: str, timeout: float = 15.0) -> None:
                deadline = time.monotonic() + timeout
                while time.monotonic() < deadline:
                    assert proc.poll() is None, "claude TUI exited early"
                    r = _run(base_cmd, ["runtime", "inspect", "draft", "--socket", str(sock)], cwd=proj, env=env, timeout=5.0)
                    if r.returncode == 0 and json.loads(r.stdout)["result"] == {"text": expected, "cursor_offset": len(expected)}:
                        return
                    time.sleep(0.05)
                raise AssertionError(f"timed out waiting for draft={expected!r}")

            def submit_pty(prompt: str) -> None:
                os.write(master, prompt.encode())
                wait_draft(prompt, timeout=8.0)
                os.write(master, b"\r")

            def wait_idle(pred=None, timeout: float = 15.0) -> dict:
                deadline = time.monotonic() + timeout
                last_sub = None
                while time.monotonic() < deadline:
                    turn, last_sub = inspect_rt("turn.status"), inspect_rt("subagents")
                    if not turn["query_active"] and not turn["loading"] and (pred is None or pred(last_sub)):
                        return last_sub
                    time.sleep(0.08)
                raise AssertionError(f"timed out waiting for TUI idle, last_sub={last_sub}")

            wait_draft("")
            row = next(
                item for item in json.loads(_run(base_cmd, ["registry", "session", "discover"], cwd=proj, env=env).stdout)["result"]["sessions"]
                if item.get("pid") == proc.pid
            )
            instance, sid = row["id"], row["session_id"]
            caps = json.loads(_run(base_cmd, ["bindings", "--socket", str(sock), "--instance", instance], cwd=proj, env=env).stdout)["result"]
            assert caps["interfaces"]["runtime"]["subagent.send-message"]["available"] is True

            # 1. Foreground child + native baseline SendMessage
            submit_pty("tui-spawn-fg")
            wait_idle(pred=lambda s: s["running"] == 0)
            fg_id = _find_child(cfg, sid, "tui-fg-init")

            base_marker = "NATIVE_TUI_BASELINE_101"
            submit_pty(f"tui-native-send:{fg_id}:{base_marker}")
            srv.wait_for_parent_notif(base_marker, timeout=12.0)
            wait_idle(pred=lambda s: s["running"] == 0, timeout=12.0)
            assert any(r["role"] == "tui_fg" for r in srv.marker_requests(base_marker))
            _wait_jsonl(cfg, f"agent-{fg_id}.jsonl", lambda rows: any(r.get("origin", {}).get("kind") == "coordinator" and base_marker in json.dumps(r) for r in rows))
            _wait_jsonl(cfg, f"{sid}.jsonl", lambda rows: any("SendMessage" in json.dumps(r) and base_marker in json.dumps(r) for r in rows))

            # 2. Running bg + sib children held
            submit_pty("tui-spawn-bg-sib")
            assert srv.held_entered["tui_bg"].wait(timeout=12.0) and srv.held_entered["tui_sib"].wait(timeout=12.0)
            sub_state = wait_idle(pred=lambda s: s["running"] == 2, timeout=12.0)
            bg_id = next(a["id"] for a in sub_state["subagents"] if a.get("description") == "tui-bg-worker")
            sib_id = next(a["id"] for a in sub_state["subagents"] if a.get("description") == "tui-sib-worker")

            # 3. Direct harnctl to completed fg_id + parent isolation
            ext_fg = "TUI_DIRECT_COMPLETED_202"
            res_fg = _send_sm(base_cmd, sock=sock, sid=sid, agent=fg_id, text=ext_fg, cwd=proj, env=env, instance=instance)
            _assert_accepted(res_fg, agent_id=fg_id, impl_id=impl_id, allowed_outcomes=allowed_outcomes, marker=ext_fg, trace_file=trace_file)
            fg_reqs = srv.wait_for_marker(ext_fg, timeout=12.0)
            srv.wait_for_parent_notif(ext_fg, timeout=12.0)
            wait_idle(pred=lambda s: s["running"] == 2, timeout=12.0)
            assert len(fg_reqs) == 1 and fg_reqs[0]["role"] == "tui_fg" and "coordinator sent a message" in fg_reqs[0]["tail_json"].lower()
            _wait_jsonl(cfg, f"agent-{fg_id}.jsonl", lambda rows: (lambda txt: ext_fg in txt and _reply_for(ext_fg) in txt)(json.dumps(rows)))
            parent_rows = _read_jsonl(cfg, f"{sid}.jsonl")
            assert not any(r.get("origin", {}).get("kind") == "human" and ext_fg in json.dumps(r) for r in parent_rows)
            assert not any("SendMessage" in json.dumps(r) and ext_fg in json.dumps(r) for r in parent_rows)

            # 4. Negative rejections while bg_id/sib_id held (0 requests)
            for s_arg, i_arg, a_arg, t_arg in (
                ("00000000-0000-4000-8000-000000000001", instance, bg_id, "NEG_WRONG_SESSION_1"),
                (sid, "wrong-instance-id", bg_id, "NEG_WRONG_INSTANCE_2"),
                (sid, instance, "a0000000000000000", "NEG_UNKNOWN_AGENT_3"),
                (sid, instance, "tui-bg-worker", "NEG_ARBITRARY_NAME_4"),
                (sid, instance, "main", "NEG_PARENT_MAIN_5"),
                (sid, instance, "default", "NEG_PARENT_DEFAULT_6"),
                (sid, instance, sid, "NEG_PARENT_SID_7"),
                (sid, instance, "*", "NEG_BROADCAST_8"),
                (sid, instance, "../escape", "NEG_PATH_9"),
                (sid, instance, bg_id, ""),
                (sid, instance, bg_id, "   "),
            ):
                _assert_rejected(
                    base_cmd,
                    ["runtime", "subagent", "send-message", "--socket", str(sock), "--instance", i_arg, "--session", s_arg, "--agent", a_arg, "--text", t_arg],
                    cwd=proj, env=env, marker=t_arg, trace_file=trace_file, srv=srv,
                )

            # 5. Running held bg_id -> release -> completed same bg_id -> sibling isolation
            run_m = "TUI_DIRECT_RUNNING_303"
            _assert_accepted(_send_sm(base_cmd, sock=sock, sid=sid, agent=bg_id, text=run_m, cwd=proj, env=env, instance=instance),
                             agent_id=bg_id, impl_id=impl_id, allowed_outcomes=allowed_outcomes, marker=run_m, trace_file=trace_file)
            time.sleep(0.3)
            assert srv.marker_requests(run_m) == []
            srv.held_release["tui_bg"].set()
            assert [r["role"] for r in srv.wait_for_marker(run_m, timeout=12.0)] == ["tui_bg"]
            srv.wait_for_parent_notif(run_m, timeout=12.0)
            wait_idle(pred=lambda s: s["running"] == 1 and all(a["id"] != bg_id for a in s["subagents"]), timeout=12.0)

            done_m = "TUI_SAME_ID_COMPLETED_404"
            _assert_accepted(_send_sm(base_cmd, sock=sock, sid=sid, agent=bg_id, text=done_m, cwd=proj, env=env, instance=instance),
                             agent_id=bg_id, impl_id=impl_id, allowed_outcomes=allowed_outcomes, marker=done_m, trace_file=trace_file)
            assert [r["role"] for r in srv.wait_for_marker(done_m, timeout=12.0)] == ["tui_bg"]
            srv.wait_for_parent_notif(done_m, timeout=12.0)
            wait_idle(pred=lambda s: s["running"] == 1, timeout=12.0)

            bg_rows = _wait_jsonl(cfg, f"agent-{bg_id}.jsonl", lambda rows: (lambda txt: run_m in txt and _reply_for(run_m) in txt and done_m in txt and _reply_for(done_m) in txt)(json.dumps(rows)))
            assert bg_rows

            srv.held_release["tui_sib"].set()
            wait_idle(pred=lambda s: s["running"] == 0, timeout=12.0)
            sib_txt = json.dumps(_read_jsonl(cfg, f"agent-{sib_id}.jsonl"))
            assert all(m not in sib_txt for m in (base_marker, ext_fg, run_m, done_m))
            assert not any(r["role"] == "tui_sib" and r["markers"] for r in srv.requests)
            return sid, fg_id
        finally:
            srv.held_release["tui_bg"].set()
            srv.held_release["tui_sib"].set()
            if slave != -1:
                os.close(slave)
            stop_drain.set()
            if proc is not None and proc.poll() is None:
                try:
                    os.killpg(proc.pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
                try:
                    proc.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    try:
                        os.killpg(proc.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                    proc.wait(timeout=3)
            os.close(master)


def _run_headless(
    base_cmd: list[str], trace_file: Path, srv: SubagentMessagesServer, impl_id: str, allowed_outcomes: set[str], other_sid: str, other_fg_id: str
) -> None:
    srv.reset_sj_events()
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-sm-sj-") as tmp:
        os.chmod(tmp, 0o700)
        cfg, proj, sock_dir, env = _make_env(Path(tmp).resolve(), srv.port)
        sock = sock_dir / "sj.sock"
        proc, send_msg, wait_event, events = _start_headless(base_cmd, sock, proj, env)
        try:
            head_caps = json.loads(_run(base_cmd, ["bindings", "--socket", str(sock)], cwd=proj, env=env).stdout)["result"]
            assert head_caps["interfaces"]["runtime"]["subagent.send-message"]["available"] is True

            c0 = len(events)
            send_msg({"type": "user", "message": {"role": "user", "content": "sj-spawn-all"}})
            res1, turn1_evs = wait_event(lambda e: e.get("type") == "result", since=c0, timeout=20.0)
            assert res1["subtype"] == "success", res1
            sid = res1["session_id"]
            assert all(srv.held_entered[k].wait(timeout=12.0) for k in ("sj_bg", "sj_bg_mid", "sj_sib"))

            started = {e.get("description"): e.get("task_id") for e in turn1_evs if e.get("type") == "system" and e.get("subtype") == "task_started"}
            fg_id = started.get("sj-fg-worker") or _find_child(cfg, sid, "sj-fg-init")
            bg_id, bg_mid_id, sib_id = started["sj-bg-worker"], started["sj-bgmid-worker"], started["sj-sib-worker"]

            # Baseline native SendMessage
            sj_base = "NATIVE_SJ_BASELINE_500"
            c1 = len(events)
            send_msg({"type": "user", "message": {"role": "user", "content": f"sj-native-send:{fg_id}:{sj_base}"}})
            srv.wait_for_parent_notif(sj_base, timeout=12.0)
            assert any(r["role"] == "sj_fg" for r in srv.marker_requests(sj_base))
            wait_event(lambda e: e.get("type") == "system" and e.get("subtype") == "task_notification" and e.get("task_id") == fg_id, since=c1)
            wait_event(lambda e: e.get("type") == "result", since=c1)

            # Direct harnctl to completed fg_id
            sj_fg = "SJ_DIRECT_COMPLETED_505"
            c2 = len(events)
            _assert_accepted(_send_sm(base_cmd, sock=sock, sid=sid, agent=fg_id, text=sj_fg, cwd=proj, env=env),
                             agent_id=fg_id, impl_id=impl_id, allowed_outcomes=allowed_outcomes, marker=sj_fg, trace_file=trace_file)
            assert [r["role"] for r in srv.wait_for_marker(sj_fg, timeout=12.0)] == ["sj_fg"]
            srv.wait_for_parent_notif(sj_fg, timeout=12.0)
            wait_event(lambda e: e.get("type") == "system" and e.get("subtype") == "task_notification" and e.get("task_id") == fg_id, since=c2)

            # Direct harnctl to held bg_id & mid-round bg_mid_id
            sj_run, sj_mid = "SJ_DIRECT_RUNNING_606", "SJ_DIRECT_MIDROUND_707"
            c3 = len(events)
            _assert_accepted(_send_sm(base_cmd, sock=sock, sid=sid, agent=bg_id, text=sj_run, cwd=proj, env=env),
                             agent_id=bg_id, impl_id=impl_id, allowed_outcomes=allowed_outcomes, marker=sj_run, trace_file=trace_file)
            _assert_accepted(_send_sm(base_cmd, sock=sock, sid=sid, agent=bg_mid_id, text=sj_mid, cwd=proj, env=env),
                             agent_id=bg_mid_id, impl_id=impl_id, allowed_outcomes=allowed_outcomes, marker=sj_mid, trace_file=trace_file)
            time.sleep(0.3)
            assert srv.marker_requests(sj_run) == [] and srv.marker_requests(sj_mid) == []

            srv.held_release["sj_bg"].set()
            srv.held_release["sj_bg_mid"].set()
            bg_reqs = srv.wait_for_marker(sj_run, timeout=12.0)
            mid_reqs = srv.wait_for_marker(sj_mid, timeout=12.0)
            assert [r["role"] for r in bg_reqs] == ["sj_bg"] and [r["role"] for r in mid_reqs] == ["sj_bg_mid"]
            assert "tool_result" in mid_reqs[0]["tail_json"]
            srv.wait_for_parent_notif(sj_run, timeout=12.0)
            srv.wait_for_parent_notif(sj_mid, timeout=12.0)
            wait_event(lambda e: e.get("type") == "system" and e.get("subtype") == "task_notification" and e.get("task_id") == bg_mid_id, since=c3)
            # Wait for bg_id's 2nd task_notification (follow-up run)
            first_bg_idx = next(i for i in range(c3, len(events)) if events[i].get("type") == "system" and events[i].get("subtype") == "task_notification" and events[i].get("task_id") == bg_id)
            wait_event(lambda e: e.get("type") == "system" and e.get("subtype") == "task_notification" and e.get("task_id") == bg_id, since=first_bg_idx + 1)

            # Completed same bg_id
            sj_same = "SJ_SAME_ID_COMPLETED_808"
            c4 = len(events)
            _assert_accepted(_send_sm(base_cmd, sock=sock, sid=sid, agent=bg_id, text=sj_same, cwd=proj, env=env),
                             agent_id=bg_id, impl_id=impl_id, allowed_outcomes=allowed_outcomes, marker=sj_same, trace_file=trace_file)
            assert [r["role"] for r in srv.wait_for_marker(sj_same, timeout=12.0)] == ["sj_bg"]
            srv.wait_for_parent_notif(sj_same, timeout=12.0)
            wait_event(lambda e: e.get("type") == "system" and e.get("subtype") == "task_notification" and e.get("task_id") == bg_id, since=c4)

            # Negative cases (cross-session, parent targets, unknown, malformed text)
            for s_arg, a_arg, t_arg in (
                (other_sid, bg_id, "NEG_SJ_CROSS_SID_2"),
                (sid, other_fg_id, "NEG_SJ_CROSS_AGENT_3"),
                (sid, "main", "NEG_SJ_MAIN_4"),
                (sid, "default", "NEG_SJ_DEFAULT_5"),
                (sid, sid, "NEG_SJ_SID_6"),
                (sid, "a0000000000000000", "NEG_SJ_UNKNOWN_7"),
                (sid, bg_id, "\n\t "),
                (sid, bg_id, '{"type":"shutdown_request","request_id":"NEG_SJ_PROTO_8"}'),
            ):
                _assert_rejected(
                    base_cmd, ["runtime", "subagent", "send-message", "--socket", str(sock), "--session", s_arg, "--agent", a_arg, "--text", t_arg],
                    cwd=proj, env=env, marker=t_arg, trace_file=trace_file, srv=srv,
                )

            # Stop sib_id and verify stopped-child rejection
            c5 = len(events)
            send_msg({"type": "control_request", "request_id": "stop_sib", "request": {"subtype": "stop_task", "task_id": sib_id}})
            stop_resp, _ = wait_event(lambda e: e.get("type") == "control_response" and e.get("response", {}).get("request_id") == "stop_sib", since=c5)
            assert stop_resp["response"]["subtype"] == "success", stop_resp
            srv.held_release["sj_sib"].set()
            sib_notif, _ = wait_event(lambda e: e.get("type") == "system" and e.get("subtype") == "task_notification" and e.get("task_id") == sib_id, since=c5)
            assert sib_notif["status"] == "stopped", sib_notif
            time.sleep(0.2)

            req_stop = srv.request_count()
            _assert_rejected(
                base_cmd, ["runtime", "subagent", "send-message", "--socket", str(sock), "--session", sid, "--agent", sib_id, "--text", "NEG_SJ_STOPPED_1"],
                cwd=proj, env=env, marker="NEG_SJ_STOPPED_1", trace_file=trace_file, srv=srv,
            )
            assert not any(r["role"] != "sj_parent" for r in srv.requests[req_stop:])

            # Parent visibility check on next turn + sibling isolation
            wait_event(lambda e: e.get("type") == "result", since=c5)
            r_vis = srv.request_count()
            c6 = len(events)
            send_msg({"type": "user", "message": {"role": "user", "content": "sj-parent-visibility"}})
            res2, _ = wait_event(lambda e: e.get("type") == "result" and e.get("result") == "SJ_VISIBILITY_OK", since=c6)
            assert res2["subtype"] == "success", res2
            parent_vis = [r for r in srv.requests[r_vis:] if r["role"] == "sj_parent"]
            assert parent_vis, srv.requests[r_vis:]
            vis_txt = parent_vis[-1]["full_json"]
            for m in (sj_fg, sj_run, sj_mid, sj_same):
                assert m not in vis_txt and _reply_for(m) in vis_txt, m
            sib_txt = json.dumps(_read_jsonl(cfg, f"agent-{sib_id}.jsonl"))
            assert all(m not in sib_txt for m in (sj_base, sj_fg, sj_run, sj_mid, sj_same))
            assert not any(r["role"] == "sj_sib" and r["markers"] for r in srv.requests)
        finally:
            srv.release_all()
            _close_headless(proc)

        # --resume evicted completed fg_id + stale stopped sib_id + wrong ID/session in fresh process
        sock_res = sock_dir / "resume.sock"
        proc_r, _, wait_r, evs_r = _start_headless(base_cmd, sock_res, proj, env, extra_args=("--resume", sid))
        try:
            res_m = "RES_EVICTED_COMPLETED_909"
            c_r = len(evs_r)
            _assert_accepted(_send_sm(base_cmd, sock=sock_res, sid=sid, agent=fg_id, text=res_m, cwd=proj, env=env),
                             agent_id=fg_id, impl_id=impl_id, allowed_outcomes=allowed_outcomes, marker=res_m, trace_file=trace_file)
            assert [r["role"] for r in srv.wait_for_marker(res_m, timeout=12.0)] == ["sj_fg"]
            wait_r(lambda e: e.get("type") == "system" and e.get("subtype") == "task_notification" and e.get("task_id") == fg_id, since=c_r)
            wait_r(lambda e: e.get("type") == "result", since=c_r)
            for bad_sid, bad_aid, bad_m in (
                (sid, sib_id, "RES_STALE_STOPPED"),
                (sid, "a0000000000000000", "RES_WRONG_ID"),
                (other_sid, fg_id, "RES_WRONG_SESSION"),
            ):
                _assert_rejected(
                    base_cmd, ["runtime", "subagent", "send-message", "--socket", str(sock_res), "--session", bad_sid, "--agent", bad_aid, "--text", bad_m],
                    cwd=proj, env=env, marker=bad_m, trace_file=trace_file, srv=srv,
                )
        finally:
            _close_headless(proc_r)

        # --resume --fork-session must not treat original session's child as belonging to the fork
        sock_fork = sock_dir / "fork.sock"
        proc_f, send_f, wait_f, evs_f = _start_headless(base_cmd, sock_fork, proj, env, extra_args=("--resume", sid, "--fork-session"))
        try:
            c_f = len(evs_f)
            send_f({"type": "user", "message": {"role": "user", "content": "sj-fork-check"}})
            res_f, _ = wait_f(lambda e: e.get("type") == "result", since=c_f, timeout=15.0)
            fork_sid = res_f["session_id"]
            assert fork_sid != sid, (fork_sid, sid)
            for bad_sid, bad_m in ((fork_sid, "FORK_OLD_CHILD_1"), (sid, "FORK_OLD_SID_2")):
                _assert_rejected(
                    base_cmd, ["runtime", "subagent", "send-message", "--socket", str(sock_fork), "--session", bad_sid, "--agent", fg_id, "--text", bad_m],
                    cwd=proj, env=env, marker=bad_m, trace_file=trace_file, srv=srv,
                )
        finally:
            _close_headless(proc_f)


def _run_permission_denied(base_cmd: list[str], trace_file: Path, srv: SubagentMessagesServer) -> None:
    for rule_kind in ("deny", "ask"):
        with tempfile.TemporaryDirectory(dir="/tmp", prefix=f"harnctl-sm-{rule_kind}-") as tmp:
            os.chmod(tmp, 0o700)
            cfg, proj, sock_dir, env = _make_env(Path(tmp).resolve(), srv.port, settings={"permissions": {rule_kind: ["SendMessage"]}})
            sock = sock_dir / f"{rule_kind}.sock"
            proc, send_msg, wait_event, events = _start_headless(base_cmd, sock, proj, env)
            try:
                c0 = len(events)
                send_msg({"type": "user", "message": {"role": "user", "content": "sj-spawn-fg"}})
                res, _ = wait_event(lambda e: e.get("type") == "result", since=c0, timeout=20.0)
                sid = res["session_id"]
                fg_id = _find_child(cfg, sid, "sj-fg-init")
                marker = f"{rule_kind.upper()}_PERMISSION_RULE_1"
                _assert_rejected(
                    base_cmd, ["runtime", "subagent", "send-message", "--socket", str(sock), "--session", sid, "--agent", fg_id, "--text", marker],
                    cwd=proj, env=env, marker=marker, trace_file=trace_file, srv=srv,
                )
            finally:
                _close_headless(proc)


def main() -> None:
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-sm-pre-") as pre_tmp, SubagentMessagesServer() as srv:
        os.chmod(pre_tmp, 0o700)
        pre_root = Path(pre_tmp).resolve()
        _, pre_proj, pre_sock_dir, pre_env = _make_env(pre_root, srv.port)
        trace_file = Path(sys.argv[2]).resolve(strict=True) if len(sys.argv) > 2 else pre_root / "trace.jsonl"
        if not trace_file.exists():
            trace_file.touch(mode=0o600)
        base_cmd = [*harnctl] if len(sys.argv) > 2 else [*harnctl, f"--trace={trace_file}"]

        caps = json.loads(_run(base_cmd, ["bindings"], cwd=pre_proj, env=pre_env, timeout=20.0).stdout)["result"]
        assert caps["version_match"], caps["installed_version"]
        cap = caps["interfaces"]["runtime"]["subagent.send-message"]
        assert cap["implemented"] is True and cap["available"] is None and cap["command"] == "runtime subagent send-message", cap
        impl_id, allowed_outcomes = cap["implementation"]["id"], JSON_OUTCOMES[cap["contract"]["effect"]]

        fake_sock, fake_sid = pre_sock_dir / "missing.sock", "00000000-0000-4000-8000-000000000099"
        for bad_args, marker in (
            (["runtime", "subagent", "send-message"], ""),
            (["runtime", "subagent", "send-message", "--socket", str(fake_sock)], ""),
            (["runtime", "subagent", "send-message", "--socket", str(fake_sock), "--session", fake_sid, "--agent", "a0123456789abcdef", "--text", "PRE_MISSING_SOCK"], "PRE_MISSING_SOCK"),
            (["runtime", "subagent", "send-message", "--socket", str(fake_sock), "--session", "bad-uuid", "--agent", "a0123456789abcdef", "--text", "PRE_BAD_UUID"], "PRE_BAD_UUID"),
            (["runtime", "subagent", "send-message", "--socket", str(fake_sock), "--session", fake_sid, "--agent", "*", "--text", "PRE_STAR"], "PRE_STAR"),
            (["runtime", "subagent", "send-message", "--socket", str(fake_sock), "--session", fake_sid, "--agent", "@foo", "--text", "PRE_AT"], "PRE_AT"),
            (["runtime", "subagent", "send-message", "--socket", str(fake_sock), "--session", fake_sid, "--agent", "default", "--text", "PRE_DEFAULT"], "PRE_DEFAULT"),
            (["runtime", "subagent", "send-message", "--socket", str(fake_sock), "--session", fake_sid, "--agent", "../foo", "--text", "PRE_PATH"], "PRE_PATH"),
            (["runtime", "subagent", "send-message", "--socket", str(fake_sock), "--session", fake_sid, "--agent", "a0123456789abcdef", "--text", ""], ""),
        ):
            _assert_rejected(base_cmd, bad_args, cwd=pre_proj, env=pre_env, marker=marker, trace_file=trace_file)

        tui_sid, tui_fg_id = _run_interactive(base_cmd, trace_file, srv, impl_id, allowed_outcomes)
        _run_headless(base_cmd, trace_file, srv, impl_id, allowed_outcomes, tui_sid, tui_fg_id)
        _run_permission_denied(base_cmd, trace_file, srv)

    print("ok: claude runtime subagent.send-message (interactive + headless + resume + deny)")


if __name__ == "__main__":
    main()
