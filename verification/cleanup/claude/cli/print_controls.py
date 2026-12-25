"""Cleanup checks for Claude cli.print and cli.print.stream controls."""

MEMBERS = [
    "print.system-prompt",
    "print.append-system-prompt",
    "print.tools",
    "print.disallowed-tools",
    "print.session-id",
    "print.setting-sources",
    "print.model",
    "print.effort",
    "print.permission-mode",
    "print.output-format",
    "print.json-schema",
    "print.max-budget-usd",
    "print.no-session-persistence",
    "permission-prompts",
    "print.stream.model",
    "print.stream.effort",
    "print.stream.permission-mode",
    "print.include-partial-messages",
    "print.forward-subagent-text",
]

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import secrets
import signal
import subprocess
import sys
import tempfile
import threading
import time

sys.dont_write_bytecode = True

from verification.fixtures.filesystem_fixture import snapshot
from verification.fixtures.claude.native_write_fixture import (
    without_usage_cache,
    BACKUP_RE,
    build_env,
    install_deadline,
    make_layout,
    run_bounded,
)
from verification.fixtures.claude.process_fixture import ps_info

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE_ARG = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None

SCRIPT_DEADLINE_S = 150
REQ_TIMEOUT_S = 15.0
EXIT_TIMEOUT_S = 6.0
POST_RELEASE_OBSERVE_S = 1.0
WRITE_TAG = "CTRL_TRY_WRITE:"
BASH_TAG = "CTRL_TRY_BASH"
PROJ_DIR_RE = re.compile(r"^(\.claude/projects/)[^/]+(/memory)?$")
ALLOWED_REPEAT_MTIME_DIRS = {
    ".claude",
    ".claude/projects",
    ".claude/sessions",
}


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


def descendants_of(root_pid: int, *, include_identity: bool = False) -> list[dict]:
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
        if include_identity:
            if enriched := ps_info(cur["pid"], include_identity=True):
                cur = enriched
        found.append(cur)
        queue.extend(by_ppid.get(cur["pid"], []))
    return found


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


def wait_for_claude_descendants(root_pid: int, timeout: float = 4.0) -> list[dict]:
    deadline = time.monotonic() + timeout
    last: list[dict] = []
    while time.monotonic() < deadline:
        last = descendants_of(root_pid, include_identity=True)
        claude_kids = [p for p in last if "claude" in p["comm"].lower()]
        if claude_kids and all(not p["stat"].startswith("Z") for p in last):
            return last
        time.sleep(0.05)
    raise AssertionError(f"expected live non-zombie claude descendant for pid={root_pid}, got={last}")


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


def _extract_write_target(messages: list[dict]) -> str | None:
    for msg in messages:
        content = msg.get("content")
        texts = []
        if isinstance(content, str):
            texts.append(content)
        elif isinstance(content, list):
            for block in content:
                if isinstance(block, dict) and isinstance(block.get("text"), str):
                    texts.append(block["text"])
        for text in texts:
            if WRITE_TAG in text:
                after = text.split(WRITE_TAG, 1)[1]
                return after.strip().split()[0]
    return None


class GatedControlsServer:
    """Isolated loopback Anthropic SSE + proxy sink supporting gated Write/Bash tool turns."""

    def __init__(self, *, gate_req1: bool = False):
        self.gate_req1 = gate_req1
        self.lock = threading.Lock()
        self.requests: list[dict] = []
        self.blocked_reqs: list[tuple[str, str]] = []
        self.req1_arrived = threading.Event()
        self.req2_arrived = threading.Event()
        self.release_req1 = threading.Event()
        if not gate_req1:
            self.release_req1.set()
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
                with outer.lock:
                    outer.requests.append(body)
                    idx = len(outer.requests)
                    if idx == 1:
                        outer.req1_arrived.set()
                    elif idx == 2:
                        outer.req2_arrived.set()

                if idx == 1 and outer.gate_req1:
                    outer.release_req1.wait(timeout=25.0)

                messages = body.get("messages", [])
                msg_blob = json.dumps(messages)
                has_tool_result = "tool_result" in msg_blob
                write_target = None if has_tool_result else _extract_write_target(messages)
                want_bash = (not has_tool_result) and (BASH_TAG in msg_blob)
                tool_names = [t.get("name") for t in body.get("tools", []) if isinstance(t, dict)]
                want_structured = (
                    (not has_tool_result)
                    and ("STRUCTURED_PROBE" in msg_blob)
                    and ("StructuredOutput" in tool_names)
                )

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
                            "id": f"msg_ctrl_{idx}",
                            "type": "message",
                            "role": "assistant",
                            "model": body.get("model", "claude-test"),
                            "content": [],
                            "usage": {"input_tokens": 10, "output_tokens": 0},
                        },
                    )
                    if want_structured:
                        emit(
                            "content_block_start",
                            index=0,
                            content_block={
                                "type": "tool_use",
                                "id": "toolu_structured_1",
                                "name": "StructuredOutput",
                                "input": {},
                            },
                        )
                        emit(
                            "content_block_delta",
                            index=0,
                            delta={
                                "type": "input_json_delta",
                                "partial_json": json.dumps({"ok": True}),
                            },
                        )
                        emit("content_block_stop", index=0)
                        emit(
                            "message_delta",
                            delta={"stop_reason": "tool_use", "stop_sequence": None},
                            usage={"output_tokens": 5},
                        )
                    elif write_target is not None:
                        emit(
                            "content_block_start",
                            index=0,
                            content_block={
                                "type": "tool_use",
                                "id": "toolu_write_1",
                                "name": "Write",
                                "input": {},
                            },
                        )
                        emit(
                            "content_block_delta",
                            index=0,
                            delta={
                                "type": "input_json_delta",
                                "partial_json": json.dumps({"file_path": write_target, "content": "ctrl-write-ok\n"}),
                            },
                        )
                        emit("content_block_stop", index=0)
                        emit(
                            "message_delta",
                            delta={"stop_reason": "tool_use", "stop_sequence": None},
                            usage={"output_tokens": 8},
                        )
                    elif want_bash:
                        emit(
                            "content_block_start",
                            index=0,
                            content_block={
                                "type": "tool_use",
                                "id": "toolu_bash_1",
                                "name": "Bash",
                                "input": {},
                            },
                        )
                        emit(
                            "content_block_delta",
                            index=0,
                            delta={
                                "type": "input_json_delta",
                                "partial_json": json.dumps({"command": "python3 -c 'print(123)'"}),
                            },
                        )
                        emit("content_block_stop", index=0)
                        emit(
                            "message_delta",
                            delta={"stop_reason": "tool_use", "stop_sequence": None},
                            usage={"output_tokens": 6},
                        )
                    else:
                        emit("content_block_start", index=0, content_block={"type": "text", "text": ""})
                        emit(
                            "content_block_delta",
                            index=0,
                            delta={"type": "text_delta", "text": "print-controls-ok"},
                        )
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


def messages_text(reqs: list[dict]) -> str:
    return json.dumps([req.get("messages", []) for req in reqs]).lower()


def tool_results(reqs: list[dict]) -> list[dict]:
    found = []
    for req in reqs:
        for msg in req.get("messages", []):
            content = msg.get("content")
            if isinstance(content, list):
                for block in content:
                    if isinstance(block, dict) and block.get("type") == "tool_result":
                        found.append(block)
    return found


def normalize_delta(before: dict, after: dict, *, allow_repeat_native: bool = False) -> dict:
    before = without_usage_cache(before, ".claude")
    after = without_usage_cache(after, ".claude")
    before_keys = set(before.keys())
    after_keys = set(after.keys())
    added = sorted(after_keys - before_keys)
    removed = sorted(before_keys - after_keys)
    changed_paths = [p for p in sorted(before_keys & after_keys) if before[p] != after[p]]
    unexpected_changed = []
    changed_files: dict[str, object] = {}
    for p in changed_paths:
        p_str = str(p)
        b_ent, a_ent = before[p], after[p]
        is_dir_meta_only = b_ent[0] == a_ent[0] and b_ent[1] == a_ent[1] and b_ent[3] is None and a_ent[3] is None
        if p_str == ".claude" and is_dir_meta_only:
            continue
        if allow_repeat_native and p_str in ALLOWED_REPEAT_MTIME_DIRS and b_ent[3] is None and a_ent[3] is None:
            if b_ent[0] == a_ent[0] and (b_ent[1] == a_ent[1] or (p_str == ".claude/projects" and (a_ent[1] & 0o777) == 0o700)):
                changed_files[f"{p_str}:mode"] = oct(a_ent[1] & 0o777)
                continue
        if allow_repeat_native and p_str == ".claude/.claude.json" and b_ent[1] == a_ent[1] and b_ent[3] == a_ent[3]:
            # Compare native rewrites separately from changes to the configuration.
            changed_files[p_str] = "rewritten unchanged"
            continue
        unexpected_changed.append(p)

    assert not removed, f"unexpectedly removed paths: {removed}"
    assert not unexpected_changed, f"unexpectedly modified preexisting paths: {unexpected_changed}"

    dirs = []
    files: dict[str, object] = dict(changed_files)
    for rel in added:
        rel_str = str(rel)
        data = after[rel][3]
        if data is None:
            m = PROJ_DIR_RE.match(rel_str)
            if m:
                dirs.append(f"{m.group(1)}<project>{m.group(2) or ''}")
            else:
                dirs.append(rel_str)
            continue
        if rel_str == ".claude/.claude.json":
            parsed = json.loads(data.decode("utf-8"))
            assert set(parsed.keys()) >= {"firstStartTime", "firstStartVersion", "machineID"}, parsed
            norm = {}
            for k, v in parsed.items():
                if k in ("firstStartTime", "machineID", "userID"):
                    norm[k] = "<volatile>"
                elif k == "lowerAutoWindowAskedOf":
                    assert isinstance(v, list) and all(re.fullmatch(r"[a-f0-9]{64}", item) for item in v), v
                    norm[k] = ["<account>" for _ in v]
                elif k == "pluginUsage" and isinstance(v, dict):
                    norm[k] = {
                        pk: ({**pv, "lastUsedAt": "<volatile>"} if isinstance(pv, dict) and "lastUsedAt" in pv else pv)
                        for pk, pv in v.items()
                    }
                else:
                    norm[k] = v
            files[rel_str] = norm
        elif BACKUP_RE.match(rel_str):
            parsed = json.loads(data.decode("utf-8"))
            assert set(parsed.keys()) >= {"firstStartTime", "firstStartVersion"}, parsed
            files[".claude/backups/.claude.json.backup.<ts>"] = {
                k: ("<volatile>" if k in ("firstStartTime", "machineID") else v) for k, v in parsed.items()
            }
        else:
            files[rel_str] = data
    for d in dirs:
        assert d.startswith(".claude"), f"unexpected directory outside .claude: {d}"
    for f in files:
        assert f.startswith(".claude/"), f"unexpected file outside .claude: {f}"
        assert not f.endswith(".jsonl"), f"unexpected persisted transcript: {f}"
    return {"dirs": sorted(dirs), "files": files}


def assert_clean_residue(config: Path, project: Path, home: Path, tmpdir: Path, *, allowed_project: set[str] = ()) -> None:
    proj_dir = config / "projects"
    if proj_dir.exists():
        assert not list(proj_dir.rglob("*.jsonl")), f"unexpected transcript: {list(proj_dir.rglob('*.jsonl'))}"
    proj_entries = {p.name for p in project.iterdir()}
    unexpected_proj = proj_entries - set(allowed_project)
    assert not unexpected_proj, f"unexpected project residue: {sorted(unexpected_proj)}"
    assert not list(home.iterdir()), f"unexpected home residue: {list(home.iterdir())}"
    assert not list(tmpdir.iterdir()), f"unexpected tmpdir residue: {list(tmpdir.iterdir())}"


def parse_print_json(proc: subprocess.CompletedProcess, *, expected_text: str = "print-controls-ok") -> dict:
    assert proc.returncode == 0, (proc.returncode, proc.stdout, proc.stderr)
    doc = json.loads(proc.stdout)
    assert doc["meta"] == {
        "harness": "claude",
        "namespace": "cli",
        "binding": "print",

        "outcome": "dispatched",
    }, doc["meta"]
    res = doc["result"]
    assert res["format"] == "json", res
    assert res["is_error"] is False, res
    assert res["text"] == expected_text, res
    assert res["payload"]["type"] == "result", res
    return res


def parse_stream_ndjson(
    proc: subprocess.CompletedProcess, *, expected_text: str = "print-controls-ok"
) -> tuple[list[dict], dict, dict]:
    assert proc.returncode == 0, (proc.returncode, proc.stdout, proc.stderr)
    lines = [json.loads(line) for line in proc.stdout.splitlines() if line.strip()]
    assert lines, "expected NDJSON output"
    events = []
    for rec in lines:
        assert rec["meta"] == {
            "harness": "claude",
            "namespace": "cli",
            "binding": "print.stream",

            "outcome": "observed",
        }, rec["meta"]
        events.append(rec["result"])
    init_events = [e["event"] for e in events if e.get("type") == "system" and e.get("subtype") == "init"]
    assert len(init_events) == 1, events
    last = events[-1]
    assert last["type"] == "result", last
    assert last["event"]["is_error"] is False, last
    assert last["event"]["result"] == expected_text, last
    return events, init_events[0], last["event"]


def harnctl_cmd(mode: str, trace_file: Path | None, *args: str) -> list[str]:
    cmd = [str(BINARY), "claude"]
    if trace_file is not None:
        cmd.append(f"--trace={trace_file}")
    cmd.extend(["cli", "print"])
    if mode == "stream":
        cmd.append("stream")
    cmd.extend(args)
    return cmd


def check_model_and_effort_independently(trace_file: Path, srv: GatedControlsServer) -> None:
    # 1. Fresh vs repeat native write parity + alias resolution for --model on both print and stream.
    resolved_aliases: dict[str, str] = {}
    for mode in ("print", "stream"):
        for alias in ("sonnet", "haiku"):
            deltas = {}
            repeat_deltas = {}
            req_models = {}
            for kind in ("native", "harnctl"):
                with tempfile.TemporaryDirectory(prefix=f"harnctl-cu-mdl-{mode}-{kind}-") as tmp:
                    root = Path(tmp).resolve()
                    home, config, project, tmpdir = make_layout(root)
                    env = build_env(home, config, tmpdir, srv.port)
                    if kind == "native":
                        cmd = [
                            "claude",
                            "-p",
                            "--output-format",
                            "stream-json" if mode == "stream" else "json",
                            *(["--verbose"] if mode == "stream" else []),
                            "--no-session-persistence",
                            "--model",
                            alias,
                            f"model-alias-{alias}",
                        ]
                    else:
                        cmd = harnctl_cmd(mode, trace_file, "--no-session-persistence", "--model", alias, f"model-alias-{alias}")

                    before = snapshot(root)
                    snap_idx = srv.snap()
                    r1 = run_bounded(cmd, cwd=project, env=env)
                    assert r1.returncode == 0, (mode, kind, alias, r1.stderr, r1.stdout)
                    after1 = snapshot(root)
                    deltas[kind] = normalize_delta(before, after1)
                    reqs = srv.since(snap_idx)
                    assert len(reqs) == 1, reqs
                    req_models[kind] = reqs[0].get("model")

                    if kind == "harnctl":
                        if mode == "print":
                            res = parse_print_json(r1)
                            assert req_models[kind] in res["payload"].get("modelUsage", {}), res["payload"]
                        else:
                            _, init_ev, final_ev = parse_stream_ndjson(r1)
                            assert init_ev.get("model") == req_models[kind], (init_ev, req_models[kind])
                            assert req_models[kind] in final_ev.get("modelUsage", {}), final_ev

                    # Repeat invocation must add zero files/dirs and match native repeat writes.
                    r2 = run_bounded(cmd, cwd=project, env=env)
                    assert r2.returncode == 0, (mode, kind, "repeat", r2.stderr)
                    after2 = snapshot(root)
                    repeat_deltas[kind] = normalize_delta(after1, after2, allow_repeat_native=True)
                    assert not repeat_deltas[kind]["dirs"], repeat_deltas[kind]
                    assert_clean_residue(config, project, home, tmpdir)

            assert deltas["harnctl"] == deltas["native"], (mode, alias, deltas)
            assert repeat_deltas["harnctl"] == repeat_deltas["native"], (mode, alias, repeat_deltas)
            assert req_models["harnctl"] == req_models["native"], (mode, alias, req_models)
            resolved_aliases[alias] = req_models["harnctl"]

    assert resolved_aliases["sonnet"] != resolved_aliases["haiku"], resolved_aliases

    # 2. Independent --model and --effort overrides against pre-seeded settings.json.
    with tempfile.TemporaryDirectory(prefix="harnctl-cu-indep-") as tmp:
        root = Path(tmp).resolve()
        home, config, project, tmpdir = make_layout(root)
        env = build_env(home, config, tmpdir, srv.port)
        settings_path = config / "settings.json"

        # 2a. --model overrides settings.model independently without altering settings.effortLevel.
        settings_path.write_text(
            json.dumps({"model": "claude-haiku-4-5-20251001", "effortLevel": "low"}),
            encoding="utf-8",
        )
        for mode in ("print", "stream"):
            idx0 = srv.snap()
            base_res = run_bounded(harnctl_cmd(mode, None, "--no-session-persistence", "base-model"), cwd=project, env=env)
            assert base_res.returncode == 0, base_res.stderr
            assert srv.since(idx0)[0].get("model") == "claude-haiku-4-5-20251001"

            idx1 = srv.snap()
            ovr_res = run_bounded(
                harnctl_cmd(mode, trace_file, "--no-session-persistence", "--model", "claude-sonnet-4-6", "ovr-model"),
                cwd=project,
                env=env,
            )
            if mode == "print":
                parse_print_json(ovr_res)
            else:
                _, init_ev, _ = parse_stream_ndjson(ovr_res)
                assert init_ev.get("model") == "claude-sonnet-4-6", init_ev
            ovr_req = srv.since(idx1)[0]
            assert ovr_req.get("model") == "claude-sonnet-4-6", ovr_req
            assert ovr_req.get("output_config", {}).get("effort") == "low", ovr_req.get("output_config")

        # 2b. --effort overrides settings.effortLevel independently without passing --model.
        settings_path.write_text(
            json.dumps({"model": "claude-sonnet-4-6", "effortLevel": "low"}),
            encoding="utf-8",
        )
        for mode in ("print", "stream"):
            idx0 = srv.snap()
            base_res = run_bounded(harnctl_cmd(mode, None, "--no-session-persistence", "base-eff"), cwd=project, env=env)
            assert base_res.returncode == 0, base_res.stderr
            base_req = srv.since(idx0)[0]
            assert base_req.get("model") == "claude-sonnet-4-6", base_req
            assert base_req.get("output_config", {}).get("effort") == "low", base_req.get("output_config")

            for level in ("medium", "high"):
                idx1 = srv.snap()
                eff_res = run_bounded(
                    harnctl_cmd(mode, trace_file, "--no-session-persistence", "--effort", level, f"ovr-eff-{level}"),
                    cwd=project,
                    env=env,
                )
                if mode == "print":
                    parse_print_json(eff_res)
                else:
                    parse_stream_ndjson(eff_res)
                eff_req = srv.since(idx1)[0]
                assert eff_req.get("model") == "claude-sonnet-4-6", eff_req
                assert eff_req.get("output_config", {}).get("effort") == level, (mode, level, eff_req.get("output_config"))

        assert_clean_residue(config, project, home, tmpdir)

    # 2c. All 5 supported effort levels (low, medium, high, xhigh, max) on default model without --model.
    with tempfile.TemporaryDirectory(prefix="harnctl-cu-eff5-") as tmp:
        root = Path(tmp).resolve()
        home, config, project, tmpdir = make_layout(root)
        env = build_env(home, config, tmpdir, srv.port)
        for mode in ("print", "stream"):
            for level in ("low", "medium", "high", "xhigh", "max"):
                idx = srv.snap()
                res = run_bounded(
                    harnctl_cmd(mode, trace_file, "--no-session-persistence", "--effort", level, f"eff5-{level}"),
                    cwd=project,
                    env=env,
                )
                if mode == "print":
                    parse_print_json(res)
                else:
                    parse_stream_ndjson(res)
                req = srv.since(idx)[0]
                assert req.get("output_config", {}).get("effort") == level, (mode, level, req)
        assert_clean_residue(config, project, home, tmpdir)


def check_permission_modes(trace_file: Path, srv: GatedControlsServer) -> None:
    # Check all 6 modes on both cli.print and cli.print.stream with real tool execution/denial behavior.
    for mode in ("print", "stream"):
        # A. acceptEdits, auto, plan, dontAsk on Write tool.
        for perm_mode in ("acceptEdits", "auto", "plan", "dontAsk"):
            with tempfile.TemporaryDirectory(prefix=f"harnctl-cu-pm-{mode}-{perm_mode}-") as tmp:
                root = Path(tmp).resolve()
                home, config, project, tmpdir = make_layout(root)
                env = build_env(home, config, tmpdir, srv.port)
                target = project / f"write_{perm_mode}.txt"
                idx = srv.snap()
                res = run_bounded(
                    harnctl_cmd(
                        mode,
                        trace_file,
                        "--no-session-persistence",
                        "--permission-mode",
                        perm_mode,
                        f"{WRITE_TAG}{target}",
                    ),
                    cwd=project,
                    env=env,
                )
                reqs = srv.since(idx)
                assert len(reqs) == 2, (mode, perm_mode, len(reqs))
                t_res = tool_results(reqs)
                assert t_res, (mode, perm_mode, reqs)

                if mode == "print":
                    out = parse_print_json(res)
                    denials = out["payload"].get("permission_denials", [])
                else:
                    _, init_ev, final_ev = parse_stream_ndjson(res)
                    assert init_ev.get("permissionMode") == perm_mode, (mode, perm_mode, init_ev)
                    denials = final_ev.get("permission_denials", [])

                if perm_mode in ("acceptEdits", "auto"):
                    assert target.exists() and target.read_text(encoding="utf-8") == "ctrl-write-ok\n", (
                        mode,
                        perm_mode,
                        target.exists(),
                    )
                    assert not t_res[0].get("is_error"), (mode, perm_mode, t_res)
                    assert denials == [], (mode, perm_mode, denials)
                    assert_clean_residue(config, project, home, tmpdir, allowed_project={target.name})
                elif perm_mode == "plan":
                    assert not target.exists(), (mode, perm_mode)
                    assert t_res[0].get("is_error") is True, (mode, perm_mode, t_res)
                    assert "plan mode" in json.dumps(t_res[0]).lower(), t_res[0]
                    assert any(d.get("tool_name") == "Write" for d in denials), denials
                    assert "plan mode" in messages_text([reqs[0]]), reqs[0].get("messages")
                    assert_clean_residue(config, project, home, tmpdir)
                else:  # dontAsk
                    assert not target.exists(), (mode, perm_mode)
                    assert t_res[0].get("is_error") is True, (mode, perm_mode, t_res)
                    assert "don't ask mode" in json.dumps(t_res[0]).lower(), t_res[0]
                    assert any(d.get("tool_name") == "Write" for d in denials), denials
                    assert_clean_residue(config, project, home, tmpdir)

        # B. Distinguish auto from acceptEdits via Bash (acceptEdits denies cleanly; auto hits classifier check).
        for perm_mode in ("acceptEdits", "auto"):
            with tempfile.TemporaryDirectory(prefix=f"harnctl-cu-bash-{mode}-{perm_mode}-") as tmp:
                root = Path(tmp).resolve()
                home, config, project, tmpdir = make_layout(root)
                env = build_env(home, config, tmpdir, srv.port)
                idx = srv.snap()
                res = run_bounded(
                    harnctl_cmd(
                        mode,
                        trace_file,
                        "--no-session-persistence",
                        "--permission-mode",
                        perm_mode,
                        BASH_TAG,
                    ),
                    cwd=project,
                    env=env,
                )
                reqs = srv.since(idx)
                assert len(reqs) == 2, (mode, perm_mode, len(reqs))
                t_res = tool_results(reqs)
                assert t_res and t_res[0].get("is_error") is True, (mode, perm_mode, t_res)
                t_blob = json.dumps(t_res[0]).lower()

                if perm_mode == "acceptEdits":
                    assert "requires approval" in t_blob or "requested permissions" in t_blob, t_res[0]
                    if mode == "print":
                        out = parse_print_json(res)
                        assert any(d.get("tool_name") == "Bash" for d in out["payload"].get("permission_denials", []))
                    else:
                        _, _, final_ev = parse_stream_ndjson(res)
                        assert any(d.get("tool_name") == "Bash" for d in final_ev.get("permission_denials", []))
                else:  # auto
                    assert "auto mode" in t_blob, t_res[0]
                    if mode == "print":
                        assert res.returncode == 0, res.stderr
                        out = json.loads(res.stdout)["result"]
                        assert out["exit_code"] == 1 and out["is_error"] is True, out
                        assert out["errors"] == out["payload"]["errors"]
                        assert any("[auto_mode_unchecked]" in e for e in out["errors"]), out
                        assert any(d.get("tool_name") == "Bash" for d in out["payload"].get("permission_denials", []))
                    else:
                        assert res.returncode == 1, res.stderr
                        events = [json.loads(line)["result"] for line in res.stdout.splitlines()]
                        init_ev, = [e["event"] for e in events if e.get("subtype") == "init"]
                        final_ev = events[-1]["event"]
                        assert final_ev["type"] == "result" and final_ev["is_error"] is True, final_ev
                        assert any("[auto_mode_unchecked]" in e for e in final_ev["errors"]), final_ev
                        assert init_ev.get("permissionMode") == "auto", init_ev
                        assert any(
                            e.get("subtype") == "informational"
                            and e.get("event", {}).get("tag") == "auto_mode_no_server_check"
                            for e in events
                        ), events
                        assert any(
                            e.get("subtype") == "permission_denied"
                            and e.get("event", {}).get("decision_reason_type") == "classifier"
                            for e in events
                        ), events
                        assert any(d.get("tool_name") == "Bash" for d in final_ev.get("permission_denials", []))
                assert_clean_residue(config, project, home, tmpdir)

        # C. default and manual override settings.json permissions.defaultMode=acceptEdits back to denying Write.
        with tempfile.TemporaryDirectory(prefix=f"harnctl-cu-pm-override-{mode}-") as tmp:
            root = Path(tmp).resolve()
            home, config, project, tmpdir = make_layout(root)
            env = build_env(home, config, tmpdir, srv.port)
            (config / "settings.json").write_text(
                json.dumps({"permissions": {"defaultMode": "acceptEdits"}}),
                encoding="utf-8",
            )

            # Baseline without --permission-mode inherits acceptEdits and allows Write.
            base_target = project / "baseline_allow.txt"
            res_base = run_bounded(
                harnctl_cmd(mode, None, "--no-session-persistence", f"{WRITE_TAG}{base_target}"),
                cwd=project,
                env=env,
            )
            assert res_base.returncode == 0, res_base.stderr
            assert base_target.exists(), (mode, "expected baseline acceptEdits from settings.json to write")
            base_target.unlink()

            for perm_mode in ("default", "manual"):
                target = project / f"override_{perm_mode}.txt"
                idx = srv.snap()
                res = run_bounded(
                    harnctl_cmd(
                        mode,
                        trace_file,
                        "--no-session-persistence",
                        "--permission-mode",
                        perm_mode,
                        f"{WRITE_TAG}{target}",
                    ),
                    cwd=project,
                    env=env,
                )
                reqs = srv.since(idx)
                assert len(reqs) == 2, (mode, perm_mode, len(reqs))
                t_res = tool_results(reqs)
                assert t_res and t_res[0].get("is_error") is True, (mode, perm_mode, t_res)
                assert "requested permissions to write" in json.dumps(t_res[0]).lower(), t_res[0]
                assert not target.exists(), (mode, perm_mode)
                if mode == "print":
                    out = parse_print_json(res)
                    assert any(d.get("tool_name") == "Write" for d in out["payload"].get("permission_denials", []))
                else:
                    _, init_ev, final_ev = parse_stream_ndjson(res)
                    assert init_ev.get("permissionMode") == "default", (mode, perm_mode, init_ev)
                    assert any(d.get("tool_name") == "Write" for d in final_ev.get("permission_denials", []))
            assert_clean_residue(config, project, home, tmpdir)


def check_lifetime_and_isolation(trace_file: Path, default_model: str) -> None:
    # 1. Abnormal termination (SIGTERM, SIGKILL, stdout_disconnect) while running with model, effort, permission-mode.
    for mode in ("print", "stream"):
        for loss_kind in ("SIGTERM", "SIGKILL", "stdout_disconnect"):
            with tempfile.TemporaryDirectory(prefix=f"harnctl-cu-loss-{mode}-{loss_kind}-") as tmp:
                root = Path(tmp).resolve()
                home, config, project, tmpdir = make_layout(root)
                gated_file = project / "must_not_exist.txt"
                with GatedControlsServer(gate_req1=True) as srv:
                    env = build_env(home, config, tmpdir, srv.port)
                    # Never pass shared trace_file on killed/disconnected runs.
                    cmd = harnctl_cmd(
                        mode,
                        None,
                        "--no-session-persistence",
                        "--model",
                        "claude-sonnet-4-6",
                        "--effort",
                        "low",
                        "--permission-mode",
                        "acceptEdits",
                        f"{WRITE_TAG}{gated_file}",
                    )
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
                        assert srv.req1_arrived.wait(timeout=REQ_TIMEOUT_S), (mode, loss_kind, "req1 timeout")
                        req1 = srv.since(0)[0]
                        assert req1.get("model") == "claude-sonnet-4-6", req1.get("model")
                        assert req1.get("output_config", {}).get("effort") == "low", req1.get("output_config")
                        tracked = wait_for_claude_descendants(proc.pid)

                        if loss_kind == "SIGTERM":
                            os.kill(proc.pid, signal.SIGTERM)
                        elif loss_kind == "SIGKILL":
                            os.kill(proc.pid, signal.SIGKILL)
                        else:
                            assert proc.stdout is not None
                            proc.stdout.close()

                        rc = proc.wait(timeout=EXIT_TIMEOUT_S)
                        if loss_kind == "SIGKILL":
                            assert rc == -signal.SIGKILL, (mode, rc)
                        else:
                            assert rc != 0, (mode, loss_kind, rc)

                        deadline = time.monotonic() + EXIT_TIMEOUT_S
                        while time.monotonic() < deadline and any(not is_gone(p["pid"]) for p in tracked):
                            time.sleep(0.05)
                        survivors = [p for p in tracked if not is_gone(p["pid"])]
                        assert not survivors, f"{mode}/{loss_kind}: lingering descendants: {survivors}"

                        srv.release_req1.set()
                        assert not srv.req2_arrived.wait(timeout=POST_RELEASE_OBSERVE_S), (
                            f"{mode}/{loss_kind}: orphaned turn continued after loss"
                        )
                        assert len(srv.requests) == 1, (mode, loss_kind, len(srv.requests))
                        assert not gated_file.exists(), f"{mode}/{loss_kind}: gated Write ran after loss"
                        assert_clean_residue(config, project, home, tmpdir)
                        assert not srv.blocked_reqs, srv.blocked_reqs
                    finally:
                        srv.release_req1.set()
                        extra = descendants_of(proc.pid, include_identity=True)
                        if proc.poll() is None:
                            proc.kill()
                            proc.wait(timeout=5)
                        for pipe in (proc.stdin, proc.stdout, proc.stderr):
                            if pipe is not None and not pipe.closed:
                                pipe.close()
                        for info in tracked + extra:
                            reap_verified(info)

    # 2. Concurrent sibling isolation + post-loss baseline hygiene in shared project & config.
    for mode, loss_kind in (("print", "SIGKILL"), ("stream", "stdout_disconnect")):
        with tempfile.TemporaryDirectory(prefix=f"harnctl-cu-sib-{mode}-") as tmp:
            root = Path(tmp).resolve()
            home, config, project, tmpdir = make_layout(root)
            sib_file = project / "sib_ok.txt"
            tgt_file = project / "tgt_blocked.txt"
            with GatedControlsServer(gate_req1=True) as sib_srv, GatedControlsServer(gate_req1=True) as tgt_srv:
                sib_env = build_env(home, config, tmpdir, sib_srv.port)
                tgt_env = build_env(home, config, tmpdir, tgt_srv.port)
                sib_proc = subprocess.Popen(
                    harnctl_cmd(
                        mode,
                        None,
                        "--no-session-persistence",
                        "--model",
                        "claude-sonnet-4-6",
                        "--effort",
                        "low",
                        "--permission-mode",
                        "acceptEdits",
                        f"{WRITE_TAG}{sib_file}",
                    ),
                    cwd=project,
                    env=sib_env,
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                )
                tgt_proc = subprocess.Popen(
                    harnctl_cmd(
                        mode,
                        None,
                        "--no-session-persistence",
                        "--model",
                        "claude-haiku-4-5-20251001",
                        "--effort",
                        "high",
                        "--permission-mode",
                        "plan",
                        f"{WRITE_TAG}{tgt_file}",
                    ),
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
                    assert sib_srv.req1_arrived.wait(timeout=REQ_TIMEOUT_S)
                    assert tgt_srv.req1_arrived.wait(timeout=REQ_TIMEOUT_S)
                    sib_tracked = wait_for_claude_descendants(sib_proc.pid)
                    tgt_tracked = wait_for_claude_descendants(tgt_proc.pid)

                    if loss_kind == "SIGKILL":
                        os.kill(tgt_proc.pid, signal.SIGKILL)
                    else:
                        assert tgt_proc.stdout is not None
                        tgt_proc.stdout.close()

                    assert tgt_proc.wait(timeout=EXIT_TIMEOUT_S) != 0
                    deadline = time.monotonic() + EXIT_TIMEOUT_S
                    while time.monotonic() < deadline and any(not is_gone(p["pid"]) for p in tgt_tracked):
                        time.sleep(0.05)
                    assert all(is_gone(p["pid"]) for p in tgt_tracked)
                    tgt_srv.release_req1.set()
                    assert not tgt_srv.req2_arrived.wait(timeout=0.6)
                    assert not tgt_file.exists()

                    # Sibling must remain alive and finish cleanly with its own controls intact.
                    assert sib_proc.poll() is None
                    assert all(not is_gone(p["pid"]) for p in sib_tracked)
                    sib_srv.release_req1.set()
                    sib_out, sib_err = sib_proc.communicate(timeout=20.0)
                    assert sib_proc.returncode == 0, sib_err
                    assert sib_srv.req2_arrived.is_set()
                    sib_req1 = sib_srv.since(0)[0]
                    assert sib_req1.get("model") == "claude-sonnet-4-6", sib_req1.get("model")
                    assert sib_req1.get("output_config", {}).get("effort") == "low", sib_req1.get("output_config")
                    assert "print-controls-ok" in sib_out
                    assert sib_file.exists() and sib_file.read_text(encoding="utf-8") == "ctrl-write-ok\n"
                finally:
                    sib_srv.release_req1.set()
                    tgt_srv.release_req1.set()
                    for proc, trk in ((sib_proc, sib_tracked), (tgt_proc, tgt_tracked)):
                        extra = descendants_of(proc.pid, include_identity=True)
                        if proc.poll() is None:
                            proc.kill()
                            proc.wait(timeout=5)
                        for pipe in (proc.stdin, proc.stdout, proc.stderr):
                            if pipe is not None and not pipe.closed:
                                pipe.close()
                        for info in trk + extra:
                            reap_verified(info)

            # Fresh baseline invocation in the same project/config dir must not inherit prior controls.
            sib_file.unlink()
            with GatedControlsServer(gate_req1=False) as base_srv:
                base_env = build_env(home, config, tmpdir, base_srv.port)
                base_target = project / "fresh_default.txt"
                res_fresh = run_bounded(
                    harnctl_cmd(mode, trace_file, "--no-session-persistence", f"{WRITE_TAG}{base_target}"),
                    cwd=project,
                    env=base_env,
                )
                fresh_reqs = base_srv.since(0)
                assert len(fresh_reqs) == 2, fresh_reqs
                assert fresh_reqs[0].get("model") == default_model, fresh_reqs[0].get("model")
                assert fresh_reqs[0].get("output_config", {}).get("effort") == "medium", (
                    fresh_reqs[0].get("output_config")
                )
                assert not base_target.exists(), "leaked acceptEdits into fresh baseline invocation"
                assert "plan mode" not in messages_text([fresh_reqs[0]]), "leaked plan mode into fresh invocation"
                if mode == "print":
                    parse_print_json(res_fresh)
                else:
                    _, init_ev, _ = parse_stream_ndjson(res_fresh)
                    assert init_ev.get("permissionMode") == "default", init_ev

                agents_res = run_bounded([BINARY, "claude", "cli", "agents", "--all"], cwd=project, env=base_env, timeout=10.0)
                assert agents_res.returncode == 0, agents_res.stderr
                assert json.loads(agents_res.stdout)["result"] == [], agents_res.stdout
                assert_clean_residue(config, project, home, tmpdir)


def check_additional_print_controls(trace_file: Path, srv: GatedControlsServer) -> None:
    """Exercise remaining print/stream parameter bindings with scoped-write and no-residue checks."""
    schema = json.dumps({"type": "object", "properties": {"ok": {"type": "boolean"}}, "required": ["ok"]})
    with tempfile.TemporaryDirectory(prefix="harnctl-cu-extra-") as tmp:
        root = Path(tmp).resolve()
        home, config, project, tmpdir = make_layout(root)
        env = build_env(home, config, tmpdir, srv.port)

        # 1. output-format text + max-budget-usd + no-session-persistence + permission-prompts none.
        before = snapshot(root)
        res_text = run_bounded(
            harnctl_cmd(
                "print",
                trace_file,
                "--output-format",
                "text",
                "--max-budget-usd",
                "0.50",
                "--no-session-persistence",
                "--permission-prompts",
                "none",
                "extra-text-probe",
            ),
            cwd=project,
            env=env,
        )
        assert res_text.returncode == 0, (res_text.returncode, res_text.stderr, res_text.stdout)
        text_doc = json.loads(res_text.stdout)
        assert text_doc["result"]["format"] == "text" and text_doc["result"]["text"] == "print-controls-ok", text_doc
        normalize_delta(before, snapshot(root))
        assert_clean_residue(config, project, home, tmpdir)

        # 2. json-schema + no-session-persistence keeps transcript persistence disabled.
        res_schema = run_bounded(
            harnctl_cmd(
                "print",
                trace_file,
                "--json-schema",
                schema,
                "--no-session-persistence",
                "STRUCTURED_PROBE",
            ),
            cwd=project,
            env=env,
        )
        schema_res = parse_print_json(res_schema, expected_text='{"ok":true}')
        assert schema_res["structured_output"] == {"ok": True}, schema_res
        assert_clean_residue(config, project, home, tmpdir)

        # 3. permission-prompts=none denies prompting Write under default permission-mode without project residue.
        denied_file = project / "denied_by_prompts.txt"
        res_pp = run_bounded(
            harnctl_cmd(
                "print",
                trace_file,
                "--permission-mode",
                "default",
                "--permission-prompts",
                "none",
                "--no-session-persistence",
                f"{WRITE_TAG}{denied_file}",
            ),
            cwd=project,
            env=env,
        )
        pp_res = parse_print_json(res_pp)
        assert not denied_file.exists(), "permission-prompts=none unexpectedly allowed Write"
        assert any(d.get("tool_name") == "Write" for d in pp_res["payload"].get("permission_denials", [])), pp_res
        assert_clean_residue(config, project, home, tmpdir)

        # 4. stream include-partial-messages + forward-subagent-text leave clean residue.
        res_stream = run_bounded(
            harnctl_cmd(
                "stream",
                trace_file,
                "--include-partial-messages",
                "--forward-subagent-text",
                "--no-session-persistence",
                "extra-stream-probe",
            ),
            cwd=project,
            env=env,
        )
        events, _, _ = parse_stream_ndjson(res_stream)
        assert any(e.get("type") == "stream_event" for e in events), events
        assert_clean_residue(config, project, home, tmpdir)


def check_print_scope(trace_file: Path, srv: GatedControlsServer) -> str:
    with tempfile.TemporaryDirectory(prefix="harnctl-cu-print-scope-") as tmp:
        root = Path(tmp).resolve()
        home, config, project, tmpdir = make_layout(root)
        env = build_env(home, config, tmpdir, srv.port)
        configured_model = "claude-sonnet-4-6"
        (config / "settings.json").write_text(json.dumps({"model": configured_model}), encoding="utf-8")
        session_id = "11111111-2222-4333-8444-555555555555"

        # Get the installed client's default and initialize its per-account
        # preferences before comparing scoped overrides in this same home.
        start = srv.snap()
        native = run_bounded(
            ["claude", "-p", "--no-session-persistence", "--setting-sources", "", "scope-probe"],
            cwd=project, env=env,
        )
        assert native.returncode == 0, native.stderr
        baseline, = srv.since(start)
        assert baseline["model"] != configured_model

        def turn(*args: str) -> tuple[str, str, set[str], str]:
            before = snapshot(root)
            start = srv.snap()
            result = parse_print_json(run_bounded(
                harnctl_cmd("print", trace_file, "--no-session-persistence", *args, "scope-probe"),
                cwd=project, env=env,
            ))
            req, = srv.since(start)
            normalize_delta(before, snapshot(root), allow_repeat_native=True)
            assert_clean_residue(config, project, home, tmpdir)
            return req["model"], json.dumps(req["system"]), {t["name"] for t in req["tools"]}, result["session_id"]

        _, system, _, _ = turn("--append-system-prompt", "scope-append")
        assert "scope-append" in system
        _, system, _, _ = turn("--system-prompt", "scope-replace")
        assert "scope-replace" in system and "scope-append" not in system

        _, system, tools, _ = turn("--tools", "Read,Bash")
        assert "scope-replace" not in system and "scope-append" not in system
        assert {"Read", "Bash"} <= tools and "Write" not in tools, tools
        _, _, tools, _ = turn("--disallowed-tools", "Bash")
        assert {"Read", "Write"} <= tools and "Bash" not in tools, tools

        model, _, tools, _ = turn("--setting-sources", "")
        assert {"Read", "Write", "Bash"} <= tools, tools
        assert model == baseline["model"], model
        model, _, _, sid = turn("--session-id", session_id)
        assert model == configured_model and sid == session_id, (model, sid)
        _, _, _, sid = turn()
        assert sid and sid != session_id, sid
        return baseline["model"]


def check_negative_validation(srv: GatedControlsServer) -> None:
    with tempfile.TemporaryDirectory(prefix="harnctl-cu-neg-") as tmp:
        root = Path(tmp).resolve()
        home, config, project, tmpdir = make_layout(root)
        env = build_env(home, config, tmpdir, srv.port)
        before = snapshot(root)
        req_before = srv.snap()

        bad_cases = (
            ("--permission-mode", "bypassPermissions", "probe"),
            ("--permission-mode", "bogus", "probe"),
            ("--permission-mode", "plan", "--permission-mode", "acceptEdits", "probe"),
            ("--effort", "bogus", "probe"),
            ("--effort", "HIGH", "probe"),
            ("--effort", "low", "--effort", "high", "probe"),
            ("--model", "", "probe"),
            ("--model", "-bad", "probe"),
            ("--model", "has space", "probe"),
            ("--model", "sonnet", "--model", "haiku", "probe"),
            ("--json-schema", "[]", "probe"),
            ("--max-budget-usd", "0", "probe"),
            ("--permission-prompts", "auto", "probe"),
        )
        for mode in ("print", "stream"):
            for bad in bad_cases:
                res = run_bounded(harnctl_cmd(mode, None, *bad), cwd=project, env=env, timeout=10.0)
                assert res.returncode != 0 and not res.stdout, (mode, bad, res.returncode, res.stdout, res.stderr)

        assert srv.snap() == req_before, "negative inputs unexpectedly hit loopback API"
        assert snapshot(root) == before, "negative inputs unexpectedly wrote to filesystem"


def verify_trace_receipts(trace_file: Path) -> None:
    entries = [json.loads(line) for line in trace_file.read_text(encoding="utf-8").splitlines() if line.strip()]
    expected_by_binding = {
        ("print", "dispatched"): {
            "print.system-prompt",
            "print.append-system-prompt",
            "print.tools",
            "print.disallowed-tools",
            "print.session-id",
            "print.setting-sources",
            "print.model",
            "print.effort",
            "print.permission-mode",
            "print.output-format",
            "print.json-schema",
            "print.max-budget-usd",
            "print.no-session-persistence",
            "permission-prompts",
        },
        ("print.stream", "streamed"): {
            "print.stream.model",
            "print.stream.effort",
            "print.stream.permission-mode",
            "print.include-partial-messages",
            "print.forward-subagent-text",
        },
    }
    for (binding, outcome), expected in expected_by_binding.items():
        matching = [
            e
            for e in entries
            if e.get("harness") == "claude"
            and e.get("namespace") == "cli"
            and e.get("binding") == binding
            and e.get("outcome") == outcome
        ]
        assert matching, f"missing receipt for {binding} in {entries}"
        seen = {c for e in matching for c in e.get("controls", [])}
        assert expected.issubset(seen), (binding, expected - seen, seen)


def main() -> None:
    install_deadline(SCRIPT_DEADLINE_S)
    try:
        with tempfile.TemporaryDirectory(prefix="harnctl-cu-print-ctrl-trace-") as trace_tmp:
            trace_file = TRACE_ARG if TRACE_ARG is not None else Path(trace_tmp) / f"trace-{secrets.token_hex(4)}.jsonl"
            if not trace_file.exists():
                trace_file.touch(mode=0o600)

            with GatedControlsServer(gate_req1=False) as srv:
                check_model_and_effort_independently(trace_file, srv)
                check_permission_modes(trace_file, srv)
                check_additional_print_controls(trace_file, srv)
                default_model = check_print_scope(trace_file, srv)
                check_negative_validation(srv)
                assert not srv.blocked_reqs, f"blocked external/unexpected requests: {srv.blocked_reqs}"

            check_lifetime_and_isolation(trace_file, default_model)
            verify_trace_receipts(trace_file)
    finally:
        signal.alarm(0)


if __name__ == "__main__":
    main()
