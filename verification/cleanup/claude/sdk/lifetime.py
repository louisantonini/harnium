"""Verify per-control effects, child cleanup, and sibling/fresh isolation across SDK Query lifetimes."""
MEMBERS = ["session.query", "session.startup", "plugins.reload", "session.reinitialize", "context"]
REQUIRES = ["sdk"]

from contextlib import contextmanager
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

sys.dont_write_bytecode = True

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE = Path(sys.argv[2]).resolve(strict=True) if len(sys.argv) > 2 else None
SDK = Path(sys.argv[3]).resolve(strict=True)
SCRIPT_DEADLINE = time.monotonic() + 140.0


def remaining(cap: float = 15.0) -> float:
    left = SCRIPT_DEADLINE - time.monotonic()
    if left <= 0:
        raise TimeoutError("cleanup script deadline exceeded")
    return min(cap, left)


def _ps_field(pid: int, field: str) -> str:
    res = subprocess.run(
        ["ps", "-p", str(pid), "-o", f"{field}="],
        capture_output=True,
        text=True,
        timeout=remaining(5.0),
    )
    return res.stdout.strip() if res.returncode == 0 else ""


def ps_info(pid: int, *, include_identity: bool = False) -> dict | None:
    res = subprocess.run(
        ["ps", "-p", str(pid), "-o", "pid=,ppid=,pgid=,stat=,comm="],
        capture_output=True,
        text=True,
        timeout=remaining(5.0),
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


def descendants_of(root_pid: int, *, include_identity: bool = True) -> list[dict]:
    res = subprocess.run(
        ["ps", "-axo", "pid=,ppid=,pgid=,stat=,comm="],
        capture_output=True,
        text=True,
        timeout=remaining(5.0),
    )
    if res.returncode != 0:
        return []
    by_ppid: dict[int, list[dict]] = {}
    for line in res.stdout.splitlines():
        parts = line.split(None, 4)
        if len(parts) < 5:
            continue
        try:
            row = {
                "pid": int(parts[0]),
                "ppid": int(parts[1]),
                "pgid": int(parts[2]),
                "stat": parts[3],
                "comm": parts[4].strip(),
            }
        except ValueError:
            continue
        by_ppid.setdefault(row["ppid"], []).append(row)
    found = []
    pending = list(by_ppid.get(root_pid, []))
    seen = {root_pid}
    while pending:
        cur = pending.pop(0)
        if cur["pid"] in seen:
            continue
        seen.add(cur["pid"])
        pending.extend(by_ppid.get(cur["pid"], []))
        if include_identity:
            enriched = ps_info(cur["pid"], include_identity=True)
            if enriched is not None:
                cur = enriched
        found.append(cur)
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


def _reap_owned_pid(expected: dict, root_pgid: int) -> None:
    pid = expected["pid"]
    cur = ps_info(pid, include_identity=True)
    if cur is None:
        return
    if (cur["pgid"] != root_pgid
            or (expected.get("lstart") and cur.get("lstart") != expected["lstart"])
            or cur["comm"] != expected["comm"]
            or cur.get("args") != expected.get("args")):
        return
    for sig, wait_s in ((signal.SIGTERM, 1.5), (signal.SIGKILL, 1.0)):
        try:
            os.kill(pid, sig)
        except ProcessLookupError:
            return
        deadline = time.monotonic() + min(wait_s, remaining(wait_s))
        while time.monotonic() < deadline:
            if is_gone(pid):
                return
            time.sleep(0.05)


def cleanup_process_tree(proc: subprocess.Popen, tracked: list[dict]) -> None:
    extra = descendants_of(proc.pid, include_identity=True)
    if proc.poll() is None:
        try:
            os.killpg(proc.pid, signal.SIGTERM)
            proc.wait(timeout=remaining(3.0))
        except subprocess.TimeoutExpired:
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            proc.wait(timeout=remaining(3.0))
        except ProcessLookupError:
            pass
    seen: set[int] = set()
    for p in tracked + extra:
        if p["pid"] not in seen:
            seen.add(p["pid"])
            _reap_owned_pid(p, proc.pid)


def wait_children_gone(proc: subprocess.Popen, tracked: list[dict], timeout: float = 8.0) -> None:
    deadline = time.monotonic() + remaining(timeout)
    while time.monotonic() < deadline:
        if not pgid_alive(proc.pid) and all(is_gone(p["pid"]) for p in tracked):
            return
        time.sleep(0.05)
    alive = [p for p in tracked if not is_gone(p["pid"])]
    raise AssertionError(f"owned children survived exit: pgid={pgid_alive(proc.pid)} alive={alive}")


class LoopbackMessages:
    """Loopback Anthropic Messages + count_tokens server."""

    def __init__(self) -> None:
        self.lock = threading.Lock()
        self.requests: list[dict] = []
        self.count_tokens_requests: list[dict] = []
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def _event(self, kind: str, **fields) -> None:
                data = json.dumps({"type": kind, **fields})
                self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())
                self.wfile.flush()

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length) if length else b"{}"
                path = self.path.split("?")[0]
                body = json.loads(raw)
                if path == "/v1/messages/count_tokens":
                    with outer.lock:
                        outer.count_tokens_requests.append(body)
                    resp = json.dumps({"input_tokens": max(1, len(raw) // 4)}).encode()
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(resp)))
                    self.end_headers()
                    self.wfile.write(resp)
                    return
                if path != "/v1/messages":
                    self.send_response(404)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                with outer.lock:
                    outer.requests.append(body)
                    msg_no = len(outer.requests)
                input_tokens = 12000 + len(json.dumps(body.get("messages", []))) * 2
                try:
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Cache-Control", "no-cache")
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self._event(
                        "message_start",
                        message=dict(
                            id=f"msg_life_{msg_no}",
                            type="message",
                            role="assistant",
                            model=body.get("model", "claude-test"),
                            content=[],
                            usage=dict(input_tokens=input_tokens, output_tokens=0),
                        ),
                    )
                    self._event("content_block_start", index=0, content_block=dict(type="text", text=""))
                    self._event("content_block_delta", index=0, delta=dict(type="text_delta", text="local-ok"))
                    self._event("content_block_stop", index=0)
                    self._event(
                        "message_delta",
                        delta=dict(stop_reason="end_turn", stop_sequence=None),
                        usage=dict(output_tokens=12),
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

    def snapshot(self) -> tuple[int, int]:
        with self.lock:
            return len(self.requests), len(self.count_tokens_requests)

    def since(self, msg_idx: int, tok_idx: int) -> tuple[list[dict], list[dict]]:
        with self.lock:
            return list(self.requests[msg_idx:]), list(self.count_tokens_requests[tok_idx:])

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self.server.shutdown()
        self.server.server_close()


class Client:
    def __init__(self, proc: subprocess.Popen, server: LoopbackMessages) -> None:
        self.proc = proc
        self.server = server
        self.records: queue.Queue = queue.Queue()
        self.stderr_chunks: list[str] = []
        threading.Thread(target=self._read_stdout, daemon=True).start()
        threading.Thread(target=self._read_stderr, daemon=True).start()

    def _read_stdout(self) -> None:
        assert self.proc.stdout is not None
        for line in self.proc.stdout:
            self.records.put(json.loads(line))
        self.records.put(None)

    def _read_stderr(self) -> None:
        assert self.proc.stderr is not None
        for line in self.proc.stderr:
            self.stderr_chunks.append(line)

    def send(self, obj: dict) -> None:
        assert self.proc.stdin is not None
        self.proc.stdin.write(json.dumps(obj) + "\n")
        self.proc.stdin.flush()

    def wait(self, kind: str, request_id: str | None = None, timeout: float = 20.0) -> dict:
        deadline = time.monotonic() + remaining(timeout)
        while True:
            left = max(0.05, deadline - time.monotonic())
            record = self.records.get(timeout=left)
            assert record is not None, (kind, self.proc.poll(), "".join(self.stderr_chunks))
            if record.get("type") == kind:
                if request_id is not None:
                    reply = record["response"]
                    assert reply["request_id"] == request_id and reply["subtype"] == "success", record
                    return reply.get("response")
                return record

    def control(self, subtype: str, request_id: str | None = None, **fields) -> dict:
        rid = request_id or f"{subtype}-{secrets.token_hex(4)}"
        self.send(dict(type="control_request", request_id=rid, request=dict(subtype=subtype, **fields)))
        return self.wait("control_response", rid)

    def turn(self, text: str) -> tuple[str, list[dict]]:
        msg_idx, tok_idx = self.server.snapshot()
        self.send(dict(type="user", message=dict(role="user", content=text)))
        result = self.wait("result", timeout=25.0)
        assert result["subtype"] == "success", result
        reqs, _ = self.server.since(msg_idx, tok_idx)
        assert reqs and any(text in json.dumps(r.get("messages", [])) for r in reqs), (text, reqs)
        return result["session_id"], reqs


def read_trace_lines() -> list[dict]:
    if TRACE is None:
        return []
    return [json.loads(line) for line in TRACE.read_text(encoding="utf-8").splitlines() if line.strip()]


def assert_isolated_receipt(prev_count: int, expected_controls: list[str]) -> None:
    if TRACE is None:
        return
    added = read_trace_lines()[prev_count:]
    assert len(added) == 1, f"expected 1 receipt, got {added}"
    rec = added[0]
    assert rec["harness"] == "claude" and rec["namespace"] == "sdk", rec
    assert rec["binding"] == "session.query", rec
    assert rec["outcome"] == "handoff_requested", rec
    assert rec.get("controls", []) == expected_controls, f"expected {expected_controls}, got {rec}"


@contextmanager
def launch_query(project: Path, env: dict, server: LoopbackMessages, *, flags: tuple[str, ...] = (), trace: bool = False):
    cmd = [str(BINARY), "claude"]
    if trace and TRACE is not None:
        cmd.append(f"--trace={TRACE}")
    cmd.extend(["sdk", "query", "--project", str(project), "--sdk", str(SDK), *flags])
    proc = subprocess.Popen(
        cmd,
        cwd=project,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        start_new_session=True,
    )
    tracked: list[dict] = []
    try:
        client = Client(proc, server)

        def capture_children() -> list[dict]:
            nonlocal tracked
            children = descendants_of(proc.pid, include_identity=True)
            assert len(children) == 1, f"expected 1 claude child, got {children}"
            tracked = children
            return children

        yield client, capture_children
    finally:
        cleanup_process_tree(proc, tracked)
        for pipe in (proc.stdin, proc.stdout, proc.stderr):
            if pipe is not None and not pipe.closed:
                try:
                    pipe.close()
                except OSError:
                    pass


def close_and_verify(client: Client, capture_children, sig: int | None) -> None:
    tracked = capture_children()
    proc = client.proc
    if sig is None:
        assert proc.stdin is not None
        proc.stdin.close()
    else:
        proc.send_signal(sig)
    status = proc.wait(timeout=remaining(10.0))
    expected = 0 if sig is None else -sig
    assert status == expected, f"expected exit {expected}, got {status}; stderr={''.join(client.stderr_chunks)}"
    wait_children_gone(proc, tracked)


def transcript_text(home: Path, session_id: str) -> str:
    matches = list((home / ".claude" / "projects").rglob(f"{session_id}.jsonl"))
    assert len(matches) == 1, f"expected 1 transcript for {session_id}, got {matches}"
    return matches[0].read_text(encoding="utf-8")


def assert_clean_fixture(home: Path, project: Path, allowed_session_pids: set[int] = ()) -> None:
    assert list(project.rglob("*")) == [], f"unexpected project residue: {list(project.rglob('*'))}"
    for base in (project, home):
        assert not list((base / ".claude").glob("settings*.json")), f"unexpected settings residue in {base}"
    sessions_dir = home / ".claude" / "sessions"
    if sessions_dir.exists():
        allowed_prefixes = tuple(f"{pid}." for pid in allowed_session_pids)
        extra = [p for p in sessions_dir.iterdir() if not p.name.startswith(allowed_prefixes)]
        assert not extra, f"unexpected session files: {extra}"


def msg_tokens(usage: dict) -> int:
    return sum(cat["tokens"] for cat in usage["categories"] if cat.get("id") == "messages")


def check_sibling_isolated(sibling: Client, sib_tracked: list[dict], home: Path, seen_markers: list[str]) -> None:
    assert sibling.proc.poll() is None and all(not is_gone(p["pid"]) for p in sib_tracked)
    sib_probe = f"sib-{secrets.token_hex(6)}"
    sid, reqs = sibling.turn(sib_probe)
    req_blob = json.dumps([r.get("messages", []) for r in reqs])
    tx = transcript_text(home, sid)
    assert sib_probe in tx
    for marker in seen_markers:
        assert marker not in req_blob, f"leaked {marker!r} into sibling request"
        assert marker not in tx, f"leaked {marker!r} into sibling transcript"


def run_fresh(project: Path, env: dict, server: LoopbackMessages, home: Path, seen_markers: list[str], extra_check=None) -> None:
    trace_before = len(read_trace_lines())
    with launch_query(project, env, server, trace=False) as (fresh, cap):
        if extra_check is not None:
            extra_check(fresh)
        fresh_probe = f"fresh-{secrets.token_hex(6)}"
        sid, reqs = fresh.turn(fresh_probe)
        req_blob = json.dumps([r.get("messages", []) for r in reqs])
        tx = transcript_text(home, sid)
        assert fresh_probe in tx
        for marker in seen_markers:
            assert marker not in req_blob, f"leaked {marker!r} into fresh request"
            assert marker not in tx, f"leaked {marker!r} into fresh transcript"
        close_and_verify(fresh, cap, None)
    assert len(read_trace_lines()) == trace_before, "fresh check must not write trace receipts"


def test_session_query(project: Path, env: dict, server: LoopbackMessages, home: Path, sibling: Client, sib_tracked: list[dict]) -> None:
    markers = []
    for sig in (None, signal.SIGTERM, signal.SIGKILL):
        marker = f"qry-{secrets.token_hex(6)}"
        markers.append(marker)
        trace_before = len(read_trace_lines())
        with launch_query(project, env, server, flags=(), trace=True) as (target, cap):
            sid, _ = target.turn(marker)
            assert marker in transcript_text(home, sid)
            close_and_verify(target, cap, sig)
        assert_isolated_receipt(trace_before, [])
        assert_clean_fixture(home, project, {p["pid"] for p in sib_tracked})
        check_sibling_isolated(sibling, sib_tracked, home, markers)
    run_fresh(project, env, server, home, markers)


def test_session_startup(project: Path, env: dict, server: LoopbackMessages, home: Path, sibling: Client, sib_tracked: list[dict]) -> None:
    # Verify pre-warmed child exits cleanly even when killed immediately after initial-startup before any turn.
    trace_before = len(read_trace_lines())
    with launch_query(project, env, server, flags=("--startup",), trace=True) as (target, cap):
        assert target.wait("control_response", "initial-startup") == {}
        assert len(cap()) == 1
        close_and_verify(target, cap, signal.SIGKILL)
    assert_isolated_receipt(trace_before, ["session.startup"])
    assert_clean_fixture(home, project, {p["pid"] for p in sib_tracked})

    markers = []
    for sig in (None, signal.SIGTERM, signal.SIGKILL):
        marker = f"start-{secrets.token_hex(6)}"
        markers.append(marker)
        trace_before = len(read_trace_lines())
        with launch_query(project, env, server, flags=("--startup",), trace=True) as (target, cap):
            assert target.wait("control_response", "initial-startup") == {}
            assert len(cap()) == 1
            sid, _ = target.turn(marker)
            assert marker in transcript_text(home, sid)
            close_and_verify(target, cap, sig)
        assert_isolated_receipt(trace_before, ["session.startup"])
        assert_clean_fixture(home, project, {p["pid"] for p in sib_tracked})
        check_sibling_isolated(sibling, sib_tracked, home, markers)
    run_fresh(project, env, server, home, markers)


def test_plugins_reload(project: Path, plugin: Path, env: dict, server: LoopbackMessages, home: Path, sibling: Client, sib_tracked: list[dict]) -> None:
    plugin_name = "lifetime-example"
    skill_file = plugin / "skills" / "probe" / "SKILL.md"
    skill_file.parent.mkdir(parents=True, exist_ok=True)
    markers = []
    for sig in (None, signal.SIGTERM, signal.SIGKILL):
        plugin_marker = f"plug-{secrets.token_hex(6)}"
        turn_marker = f"pturn-{secrets.token_hex(6)}"
        markers.extend((plugin_marker, turn_marker))
        skill_file.write_text(f"---\ndescription: {plugin_marker}\n---\nBody\n")
        trace_before = len(read_trace_lines())
        with launch_query(project, env, server, flags=("--reload-plugins",), trace=True) as (target, cap):
            init = target.wait("control_response", "initial-plugins")
            assert not any(p["name"] == plugin_name for p in init["plugins"])
            assert plugin_marker not in json.dumps(init["commands"])
            reloaded = target.control("reload_plugins", options={"addPlugins": [{"type": "local", "path": str(plugin)}]})
            assert any(p["name"] == plugin_name for p in reloaded["plugins"]), reloaded
            assert plugin_marker in json.dumps(reloaded["commands"]), reloaded
            sid, reqs = target.turn(turn_marker)
            assert plugin_marker in json.dumps(reqs), "reloaded plugin skill missing from model turn"
            assert turn_marker in transcript_text(home, sid)
            close_and_verify(target, cap, sig)
        assert_isolated_receipt(trace_before, ["plugins.reload"])
        assert_clean_fixture(home, project, {p["pid"] for p in sib_tracked})

        sib_reload = sibling.control("reload_plugins", options={})
        assert not any(p["name"] == plugin_name for p in sib_reload["plugins"])
        assert plugin_marker not in json.dumps(sib_reload["commands"])
        check_sibling_isolated(sibling, sib_tracked, home, markers)

    def check_fresh(fresh: Client) -> None:
        cmds = fresh.control("supported_commands")
        assert not any(m in json.dumps(cmds) for m in markers)

    run_fresh(project, env, server, home, markers, extra_check=check_fresh)


def test_session_reinitialize(project: Path, env: dict, server: LoopbackMessages, home: Path, sibling: Client, sib_tracked: list[dict]) -> None:
    markers = []
    for sig in (None, signal.SIGTERM, signal.SIGKILL):
        turn_marker = f"reinit-{secrets.token_hex(6)}"
        markers.append(turn_marker)
        trace_before = len(read_trace_lines())
        with launch_query(project, env, server, flags=("--reinitialize",), trace=True) as (target, cap):
            before = target.wait("control_response", "initial-reinitialize")
            child, = cap()
            assert before["pid"] == child["pid"], (before["pid"], child["pid"])
            assert before["output_style"] == "default", before["output_style"]
            target.control("apply_flag_settings", settings={"outputStyle": "Explanatory"})
            after = target.control("reinitialize")
            assert after["pid"] == before["pid"] == child["pid"]
            assert after["output_style"] == "Explanatory", after
            sid, _ = target.turn(turn_marker)
            assert turn_marker in transcript_text(home, sid)
            close_and_verify(target, cap, sig)
        assert_isolated_receipt(trace_before, ["session.reinitialize"])
        assert_clean_fixture(home, project, {p["pid"] for p in sib_tracked})

        sib_reinit = sibling.control("reinitialize")
        assert sib_reinit["output_style"] == "default", sib_reinit
        check_sibling_isolated(sibling, sib_tracked, home, markers)

    def check_fresh(fresh: Client) -> None:
        fresh_reinit = fresh.control("reinitialize")
        assert fresh_reinit["output_style"] == "default", fresh_reinit

    run_fresh(project, env, server, home, markers, extra_check=check_fresh)


def test_context(project: Path, env: dict, server: LoopbackMessages, home: Path, sibling: Client, sib_tracked: list[dict]) -> None:
    markers = []
    # A new query can contain unattributed tokens before the first turn.
    with launch_query(project, env, server, trace=False) as (empty, _):
        baseline = empty.control("get_context_usage", detail="summary")["messageBreakdown"]
    for detail, sig in (
        ("summary", None),
        ("summary", signal.SIGTERM),
        ("summary", signal.SIGKILL),
        ("full", None),
        ("full", signal.SIGKILL),
    ):
        marker = f"ctx-{detail}-{secrets.token_hex(6)}"
        markers.append(marker)
        prompt = f"{marker} " + ("context-payload " * 250)
        sib_before = sibling.control("get_context_usage", detail="summary")
        trace_before = len(read_trace_lines())
        msg_idx, tok_idx = server.snapshot()
        with launch_query(project, env, server, flags=("--context", detail), trace=True) as (target, cap):
            c0 = target.wait("control_response", "initial-context")
            assert c0["maxTokens"] > 0 and c0["totalTokens"] > 0 and c0["categories"], c0
            _, init_tok_reqs = server.since(msg_idx, tok_idx)
            if detail == "summary":
                assert len(init_tok_reqs) == 0, init_tok_reqs
            else:
                assert len(init_tok_reqs) > 0, "expected count_tokens calls for --context full"

            sid, _ = target.turn(prompt)
            assert marker in transcript_text(home, sid)

            msg_idx2, tok_idx2 = server.snapshot()
            c1 = target.control("get_context_usage", detail=detail)
            _, post_tok_reqs = server.since(msg_idx2, tok_idx2)
            if detail == "summary":
                assert len(post_tok_reqs) == 0, post_tok_reqs
            else:
                assert len(post_tok_reqs) > 0, "expected count_tokens calls for get_context_usage full"
            assert c1["totalTokens"] > c0["totalTokens"], (c0["totalTokens"], c1["totalTokens"])
            assert msg_tokens(c1) > msg_tokens(c0), (c0["categories"], c1["categories"])

            close_and_verify(target, cap, sig)
        assert_isolated_receipt(trace_before, ["context"])
        assert_clean_fixture(home, project, {p["pid"] for p in sib_tracked})

        sib_after = sibling.control("get_context_usage", detail="summary")
        assert sib_after["totalTokens"] == sib_before["totalTokens"], (sib_before, sib_after)
        assert msg_tokens(sib_after) == msg_tokens(sib_before)
        check_sibling_isolated(sibling, sib_tracked, home, markers)

    def check_fresh(fresh: Client) -> None:
        fresh_ctx = fresh.control("get_context_usage", detail="summary")
        assert fresh_ctx["messageBreakdown"] == baseline, fresh_ctx
        assert msg_tokens(fresh_ctx) == baseline["unattributedTokens"], fresh_ctx

    run_fresh(project, env, server, home, markers, extra_check=check_fresh)


def main() -> None:
    with tempfile.TemporaryDirectory() as tmp, LoopbackMessages() as server:
        home = Path(tmp).resolve()
        (home / ".claude").mkdir()
        project = home / "project"
        project.mkdir()
        plugin = home / "plugin"
        manifest = plugin / ".claude-plugin" / "plugin.json"
        manifest.parent.mkdir(parents=True)
        manifest.write_text(json.dumps({"name": "lifetime-example"}))

        env = dict(
            PATH=os.environ["PATH"],
            HOME=str(home),
            TMPDIR=str(home),
            CLAUDE_CONFIG_DIR=str(home / ".claude"),
            ANTHROPIC_AUTH_TOKEN="local-test",
            ANTHROPIC_BASE_URL=server.base_url,
            DISABLE_AUTOUPDATER="1",
            CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
            GIT_CONFIG_NOSYSTEM="1",
            GIT_CONFIG_GLOBAL="/dev/null",
        )

        # Sibling observer runs without --trace so it earns zero trace credit.
        with launch_query(project, env, server, flags=(), trace=False) as (sibling, cap_sib):
            sib_sid, _ = sibling.turn("sibling-baseline")
            assert "sibling-baseline" in transcript_text(home, sib_sid)
            sib_tracked = cap_sib()

            test_session_query(project, env, server, home, sibling, sib_tracked)
            test_session_startup(project, env, server, home, sibling, sib_tracked)
            test_plugins_reload(project, plugin, env, server, home, sibling, sib_tracked)
            test_session_reinitialize(project, env, server, home, sibling, sib_tracked)
            test_context(project, env, server, home, sibling, sib_tracked)

            close_and_verify(sibling, cap_sib, None)
        assert_clean_fixture(home, project)
        assert read_trace_lines() or TRACE is None


if __name__ == "__main__":
    main()
