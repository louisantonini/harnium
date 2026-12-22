"""Check disposable ACP child, real tool-call event streaming, abrupt exit cleanup, and non-leakage."""
MEMBERS = ["acp.turn.events", "acp.turn.tool-calls"]

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import secrets
import select
import signal
import subprocess
import sys
import tempfile
import threading
import time

from verification.fixtures.filesystem_fixture import snapshot
from verification.fixtures.antigravity.loopback_fixture import (
    init_dummy_auth,
    isolated_env,
    wait_child,
    wait_for_exit,
)


class _ReusableServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


class ToolCallGeminiServer:
    """Loopback Gemini SSE server that issues a real read_file functionCall and optionally holds functionResponse."""

    def __init__(self, target_path: Path):
        self.target_path = target_path
        self.allow_tool = True
        self.hold_after_fr = False
        self.fr_entered = threading.Event()
        self.fr_release = threading.Event()
        self.requests: list[tuple[str, dict | str]] = []
        self._lock = threading.Lock()
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_POST(self):
                length = int(self.headers.get("content-length", 0))
                raw = self.rfile.read(length).decode("utf-8", "replace")
                try:
                    parsed: dict | str = json.loads(raw) if raw else {}
                except json.JSONDecodeError:
                    parsed = raw
                with outer._lock:
                    outer.requests.append((self.path, parsed))

                contents = parsed.get("contents", []) if isinstance(parsed, dict) else []
                has_fr = any(
                    any("functionResponse" in part for part in item.get("parts", []))
                    for item in contents
                    if isinstance(item, dict)
                )
                if "flash-lite" in self.path:
                    parts = [{"text": "title"}]
                elif outer.allow_tool and not has_fr:
                    parts = [{"functionCall": {"name": "read_file", "args": {"Path": str(outer.target_path)}}}]
                else:
                    if outer.hold_after_fr:
                        outer.fr_entered.set()
                        outer.fr_release.wait(timeout=20)
                    parts = [{"text": "TOOL_TURN_DONE"}]

                chunk = {
                    "candidates": [{"content": {"parts": parts, "role": "model"}, "finishReason": "STOP", "index": 0}],
                    "usageMetadata": {"promptTokenCount": 8, "candidatesTokenCount": 2, "totalTokenCount": 10},
                }
                payload = f"data: {json.dumps(chunk)}\n\n".encode("utf-8")
                try:
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Content-Length", str(len(payload)))
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.wfile.write(payload)
                    self.wfile.flush()
                except (BrokenPipeError, ConnectionResetError, OSError):
                    pass

            def log_message(self, *args):
                pass

        self._server = _ReusableServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_port}"

    def snapshot_len(self) -> int:
        with self._lock:
            return len(self.requests)

    def since(self, idx: int) -> list[tuple[str, dict | str]]:
        with self._lock:
            return list(self.requests[idx:])

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self.fr_release.set()
        self._server.shutdown()
        self._server.server_close()


def read_events_until(proc, predicate, timeout=20.0):
    events = []
    deadline = time.monotonic() + timeout
    assert proc.stdout is not None
    while time.monotonic() < deadline:
        remaining = max(0.05, deadline - time.monotonic())
        ready, _, _ = select.select([proc.stdout], [], [], remaining)
        if not ready:
            continue
        raw = proc.stdout.readline()
        if not raw:
            break
        line = raw.decode("utf-8", "replace").strip()
        if not line:
            continue
        events.append(json.loads(line))
        if predicate(events):
            return events
    raise AssertionError(f"timed out waiting for expected stream events; got {events}")


def check_clean_after(pid, root, tmp, project, other, before_project, before_other):
    wait_for_exit(pid)
    assert not list(tmp.glob("harnctl-*")), list(tmp.glob("harnctl-*"))
    assert not list(root.rglob("harnctl-*")), list(root.rglob("harnctl-*"))
    assert snapshot(project) == before_project
    assert snapshot(other) == before_other


def kill_if_alive(pid):
    if pid is not None:
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass


def run_abrupt(cli, args, env, root, tmp, project, other, before_project, before_other, srv, mode, *, expect_tools_stream):
    pid = None
    srv.fr_entered.clear()
    srv.fr_release.clear()
    srv.hold_after_fr = True
    try:
        with subprocess.Popen(
            [*cli, *args],
            env=env,
            cwd=root,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            bufsize=0,
        ) as proc:
            try:
                pid = wait_child(proc, " acp")
                assert srv.fr_entered.wait(timeout=15), f"turn never reached functionResponse for {args}"
                if expect_tools_stream:
                    streamed = read_events_until(
                        proc,
                        lambda evs: any(e["result"].get("event") == "tool_call" for e in evs)
                        and any(
                            e["result"].get("event") in ("tool_call", "tool_call_update")
                            and e["result"].get("status") == "completed"
                            for e in evs
                        ),
                        timeout=15.0,
                    )
                    tc = next(e["result"] for e in streamed if e["result"].get("event") == "tool_call")
                    assert tc["name"] == "read_file" and tc["kind"] == "read" and tc["tool_call_id"], tc
                    done_ev = next(
                        e["result"] for e in streamed
                        if e["result"].get("event") in ("tool_call", "tool_call_update")
                        and e["result"].get("status") == "completed"
                    )
                    assert done_ev["tool_call_id"] == tc["tool_call_id"], (tc, done_ev)
                else:
                    streamed = read_events_until(
                        proc,
                        lambda evs: any(e["result"].get("event") == "turn_active" for e in evs),
                        timeout=15.0,
                    )
                    assert not any(
                        e["result"].get("event") in ("tool_call", "tool_call_update") for e in streamed
                    ), streamed

                if mode == "pipe":
                    assert proc.stdout is not None
                    proc.stdout.close()
                    srv.fr_release.set()
                    rc = proc.wait(timeout=20)
                    err = proc.stderr.read() if proc.stderr else b""
                    assert rc != 0, (rc, err)
                else:
                    proc.send_signal(mode)
                    srv.fr_release.set()
                    out, err = proc.communicate(timeout=40)
                    assert proc.returncode == -mode, (mode, proc.returncode, out, err)
            finally:
                srv.fr_release.set()
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)
        check_clean_after(pid, root, tmp, project, other, before_project, before_other)
        pid = None
    finally:
        srv.hold_after_fr = False
        srv.fr_release.set()
        kill_if_alive(pid)


def run_complete(cli, args, env, root, tmp, project, other, before_project, before_other, srv):
    start_idx = srv.snapshot_len()
    pid = None
    srv.hold_after_fr = False
    srv.fr_release.set()
    try:
        with subprocess.Popen(
            [*cli, *args],
            env=env,
            cwd=root,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        ) as proc:
            try:
                pid = wait_child(proc, " acp")
                out, err = proc.communicate(timeout=40)
                assert proc.returncode == 0, err.decode("utf-8", "replace")
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)
        check_clean_after(pid, root, tmp, project, other, before_project, before_other)
        pid = None
    finally:
        kill_if_alive(pid)
    events = [json.loads(line) for line in out.decode("utf-8").splitlines() if line.strip()]
    return events, srv.since(start_idx), out.decode("utf-8")


binary = Path(sys.argv[1]).resolve()
trace_path = Path(sys.argv[2]).resolve()
cli = [binary, "antigravity", f"--trace={trace_path}"]
setup_cli = [binary, "antigravity"]

with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    home, tmp, project, other = root / "home", root / "tmp", root / "project", root / "other"
    for d in (home, tmp, project, other):
        d.mkdir()
    target = project / "fixture_target.txt"
    payload_marker = f"TOOL_PAYLOAD_{secrets.token_hex(6)}"
    target.write_text(f"{payload_marker}\n", encoding="utf-8")

    with ToolCallGeminiServer(target) as srv:
        env = isolated_env(home, tmp, base_url=srv.url)
        init_dummy_auth(env, home)
        before_project, before_other = snapshot(project), snapshot(other)

        # 1. Fail-closed check before model execution.
        before_reqs = srv.snapshot_len()
        bad = subprocess.run(
            [*cli, "acp", "turn", "events", "--project", str(project), "--session", "missing-sid", "--text", "never"],
            env=env,
            cwd=root,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=30,
        )
        assert bad.returncode != 0 and not bad.stdout, bad
        assert srv.snapshot_len() == before_reqs, "invalid session submitted model request"

        # 2. acp.turn.events alone (no --tools) on a real tool-calling turn.
        base_args = ["acp", "turn", "events", "--project", str(project), "--text", "Read fixture_target.txt"]
        for sig in (signal.SIGTERM, signal.SIGKILL):
            run_abrupt(
                cli, base_args, env, root, tmp, project, other, before_project, before_other,
                srv, sig, expect_tools_stream=False,
            )

        events_plain, reqs_plain, raw_plain = run_complete(
            cli, base_args, env, root, tmp, project, other, before_project, before_other, srv,
        )
        assert any(payload_marker in json.dumps(body) for _, body in reqs_plain), reqs_plain
        assert payload_marker not in raw_plain, "private file contents leaked to event stream"
        results_plain = [e["result"] for e in events_plain]
        assert all(
            e["meta"]["harness"] == "antigravity"
            and e["meta"]["namespace"] == "acp"
            and e["meta"]["binding"] == "acp.turn.events"
            and e["meta"]["outcome"] == "observed"
            for e in events_plain
        ), events_plain
        plain_sid = results_plain[0]["session_id"]
        assert plain_sid and all(r["session_id"] == plain_sid for r in results_plain), results_plain
        plain_names = [r["event"] for r in results_plain]
        assert "session_created" in plain_names and "turn_active" in plain_names, plain_names
        assert any(r.get("event") == "turn_completed" and r.get("stop_reason") == "end_turn" for r in results_plain), results_plain
        assert not any(r.get("event") in ("tool_call", "tool_call_update") for r in results_plain), (
            "tool events emitted without --tools", results_plain
        )

        # 3. acp.turn.tool-calls (--tools) with real observed tool_call + tool_call_update and abrupt cleanup.
        tools_args = ["acp", "turn", "events", "--tools", "--project", str(project), "--text", "Read fixture_target.txt"]
        for mode in (signal.SIGTERM, signal.SIGKILL, "pipe"):
            run_abrupt(
                cli, tools_args, env, root, tmp, project, other, before_project, before_other,
                srv, mode, expect_tools_stream=True,
            )

        events_tools, reqs_tools, raw_tools = run_complete(
            cli, tools_args, env, root, tmp, project, other, before_project, before_other, srv,
        )
        assert any(payload_marker in json.dumps(body) for _, body in reqs_tools), reqs_tools
        assert payload_marker not in raw_tools, "private file contents leaked to --tools event stream"
        results_tools = [e["result"] for e in events_tools]
        assert all(
            e["meta"]["harness"] == "antigravity"
            and e["meta"]["namespace"] == "acp"
            and e["meta"]["binding"] == "acp.turn.events"
            and e["meta"]["outcome"] == "observed"
            for e in events_tools
        ), events_tools
        tools_sid = results_tools[0]["session_id"]
        assert tools_sid and tools_sid != plain_sid and all(r["session_id"] == tools_sid for r in results_tools), results_tools
        names_tools = [r["event"] for r in results_tools]
        assert "session_created" in names_tools and "turn_active" in names_tools, names_tools
        assert any(r.get("event") == "turn_completed" and r.get("stop_reason") == "end_turn" for r in results_tools), results_tools

        tc_events = [r for r in results_tools if r.get("event") == "tool_call"]
        tcu_events = [r for r in results_tools if r.get("event") == "tool_call_update"]
        assert len(tc_events) == 1, (tc_events, tcu_events)
        tc = tc_events[0]
        assert tc["name"] == "read_file" and tc["kind"] == "read" and tc["tool_call_id"], tc
        assert tc["status"] in ("in_progress", "completed"), tc
        if tc["status"] == "in_progress" or tcu_events:
            assert tcu_events, (tc, tcu_events)
            tcu = tcu_events[-1]
            assert tcu["name"] == "read_file" and tcu["kind"] == "read" and tcu["status"] == "completed", tcu
            assert tcu["tool_call_id"] == tc["tool_call_id"], (tc, tcu)
        assert any(
            r.get("event") in ("tool_call", "tool_call_update")
            and r.get("status") == "completed"
            and r.get("tool_call_id") == tc["tool_call_id"]
            for r in results_tools
        ), (tc_events, tcu_events)

        # 4. Non-leakage: subsequent turn without --tools must not emit tool events; sibling project stays isolated.
        events_after, _, _ = run_complete(
            setup_cli, base_args, env, root, tmp, project, other, before_project, before_other, srv,
        )
        assert not any(e["result"].get("event") in ("tool_call", "tool_call_update") for e in events_after), events_after
        after_sid = events_after[0]["result"]["session_id"]

        srv.allow_tool = False
        events_other, _, _ = run_complete(
            setup_cli,
            ["acp", "turn", "events", "--project", str(other), "--text", "OTHER_PLAIN"],
            env, root, tmp, project, other, before_project, before_other, srv,
        )
        srv.allow_tool = True
        other_sid = events_other[0]["result"]["session_id"]
        other_list = json.loads(subprocess.check_output(
            [*setup_cli, "acp", "session", "list", "--project", str(other)],
            env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=30,
        ))["result"]["sessions"]
        other_ids = {s["id"] for s in other_list}
        assert other_sid in other_ids and not ({plain_sid, tools_sid, after_sid} & other_ids), other_ids

        # 5. Verify isolated trace receipts.
        records = [json.loads(line) for line in trace_path.read_text(encoding="utf-8").splitlines() if line.strip()]
        assert all(len(r.get("controls", [])) <= 1 for r in records), records
        for expected_controls in ([], ["acp.turn.tool-calls"]):
            assert any(
                r.get("harness") == "antigravity"
                and r.get("namespace") == "acp"
                and r.get("binding") == "acp.turn.events"
                and r.get("outcome") == "streamed"
                and r.get("controls") == expected_controls
                for r in records
            ), (expected_controls, records)
