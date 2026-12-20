"""Cleanup check for cli launch and its composable session controls in an isolated PTY."""

MEMBERS = [
    "launch",
    "cli.effort",
    "cli.fork",
    "cli.model",
    "cli.permissions",
    "cli.prompt",
    "cli.resume",
    "cli.session-id",
    "cli.settings",
    "cli.settings.sources",
    "cli.system-prompt",
    "cli.system-prompt.file",
    "cli.system-prompt.append",
    "cli.system-prompt.append.file",
    "cli.tools",
    "cli.tools.deny",
]

import errno
import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import select
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time
import uuid

from filesystem_fixture import snapshot

sys.dont_write_bytecode = True

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE_ARG = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None
CLAUDE_BIN = shutil.which("claude")
if not CLAUDE_BIN:
    raise RuntimeError("native claude binary not found in PATH")

READY_TIMEOUT_S = 20.0
HELPER_POLL_S = 3.0
EXIT_TIMEOUT_S = 10.0
POST_EXIT_SETTLE_S = 2.0
SCRIPT_DEADLINE_S = 150
DEFAULT_SYSTEM_MARKER = "You are an agent working with the user toward their goals"
ALLOWED_NATIVE_HELPER_ARGS = "caffeinate -i -t 300"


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
            enriched = ps_info(cur["pid"], include_identity=True)
            if enriched is not None:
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
        raise RuntimeError(f"refusing to signal PID-reused process {cur} (expected lstart {expected['lstart']})")
    if cur["comm"] != expected["comm"] or cur.get("args") != expected.get("args"):
        raise RuntimeError(f"refusing to signal mismatched process {cur} (expected {expected})")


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


class _ReusableThreadingHTTPServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


class LocalMessagesServer:
    """Loopback Anthropic Messages SSE server for isolated interactive Claude checks."""

    def __init__(self):
        self.lock = threading.Lock()
        self.messages_reqs: list[dict] = []
        self.other_reqs: list[str] = []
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
                    outer.messages_reqs.append(body)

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
                            "id": f"msg_{len(outer.messages_reqs)}",
                            "type": "message",
                            "role": "assistant",
                            "model": body["model"],
                            "content": [],
                            "usage": {"input_tokens": 8, "output_tokens": 0},
                        },
                    )
                    emit("content_block_start", index=0, content_block={"type": "text", "text": ""})
                    emit("content_block_delta", index=0, delta={"type": "text_delta", "text": "local-ok"})
                    emit("content_block_stop", index=0)
                    emit(
                        "message_delta",
                        delta={"stop_reason": "end_turn", "stop_sequence": None},
                        usage={"output_tokens": 1},
                    )
                    emit("message_stop")
                except (BrokenPipeError, ConnectionResetError):
                    pass

        self._server = _ReusableThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self._server.server_address[1]
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self._server.shutdown()
        self._server.server_close()

    def snapshot_len(self) -> int:
        with self.lock:
            return len(self.messages_reqs)

    def since(self, idx: int) -> list[dict]:
        with self.lock:
            return list(self.messages_reqs[idx:])


def system_text(reqs: list[dict]) -> str:
    parts = []
    for req in reqs:
        system = req.get("system")
        if isinstance(system, str):
            parts.append(system)
        elif isinstance(system, list):
            parts.extend(block.get("text", "") for block in system if isinstance(block, dict))
    return "\n".join(parts)


def tool_names(reqs: list[dict]) -> set[str]:
    assert reqs, "no requests reached loopback /v1/messages"
    return {t["name"] for t in reqs[0].get("tools", []) if isinstance(t, dict) and "name" in t}


def resolve_revision(env: dict, cwd: Path) -> str:
    if rev := os.environ.get("HARNCTL_TARGET_REVISION"):
        return rev
    res = subprocess.run(
        [str(BINARY), "claude", "bindings"],
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=10,
        check=True,
    )
    return json.loads(res.stdout)["result"]["installed_version"]


def drain_ready(master: int, output: bytearray) -> bool:
    if not select.select([master], [], [], 0.1)[0]:
        return True
    try:
        chunk = os.read(master, 8192)
    except OSError as exc:
        if exc.errno == errno.EIO:
            return False
        raise
    if not chunk:
        return False
    output.extend(chunk)
    if b"\x1b[6n" in chunk:
        try:
            os.write(master, b"\x1b[1;1R")
        except OSError:
            pass
    return True


def _collect_survivors(root_pid: int, tracked: list[dict]) -> list[dict]:
    candidate_pids: list[int] = []
    seen: set[int] = set()
    for row in tracked + descendants_of(root_pid) + [r for r in process_table() if r["pgid"] == root_pid]:
        pid = row["pid"]
        if pid == root_pid or pid in seen:
            continue
        seen.add(pid)
        candidate_pids.append(pid)
    survivors = []
    for pid in candidate_pids:
        info = ps_info(pid, include_identity=True)
        if info is not None:
            survivors.append(info)
    return survivors


def _normalize_sigkill_survivors(root_pid: int, pre_tracked: list[dict], survivors: list[dict]) -> list[tuple]:
    pre_by_pid = {p["pid"]: p for p in pre_tracked}
    sigs = []
    for surv in survivors:
        pre = pre_by_pid.get(surv["pid"])
        assert pre is not None, f"extra/untracked survivor after SIGKILL (root {root_pid}): {surv}"
        assert pre["ppid"] == root_pid and pre["pgid"] == root_pid, (
            f"survivor {surv} did not originate as direct child of {root_pid}: pre={pre}"
        )
        assert surv["lstart"] == pre["lstart"], f"PID reuse detected for {surv} vs {pre}"
        assert surv["ppid"] == 1 and surv["pgid"] == root_pid, (
            f"unexpected post-SIGKILL survivor ancestry (root {root_pid}): {surv}"
        )
        comm_base = os.path.basename(surv["comm"])
        assert comm_base == "caffeinate" and surv["args"] == ALLOWED_NATIVE_HELPER_ARGS, (
            f"unexpected non-helper survivor after SIGKILL: {surv}"
        )
        sigs.append((comm_base, surv["args"], pre["ppid"] == root_pid, surv["ppid"] == 1, surv["pgid"] == root_pid))
    return sorted(sigs)


def run_interactive_launch(
    cmd: list[str],
    *,
    cwd: Path,
    env: dict,
    srv: LocalMessagesServer,
    expect_prompt: bool,
    exit_mode: str,
    await_helper: bool = False,
) -> dict:
    req_start = srv.snapshot_len()
    proj_before = snapshot(cwd)
    master, slave = pty.openpty()
    proc = None
    tracked: list[dict] = []
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
        proc = subprocess.Popen(
            cmd,
            cwd=cwd,
            env=env,
            stdin=slave,
            stdout=slave,
            stderr=slave,
            start_new_session=True,
        )
        os.close(slave)
        slave = -1

        output = bytearray()
        deadline = time.monotonic() + READY_TIMEOUT_S
        prompt_marker = "❯".encode("utf-8")
        ready = False
        while time.monotonic() < deadline and proc.poll() is None:
            if not drain_ready(master, output):
                break
            if expect_prompt:
                if srv.since(req_start) and b"local-ok" in output:
                    ready = True
                    break
            elif prompt_marker in output:
                ready = True
                break

        assert proc.poll() is None, (
            f"interactive launch {cmd} exited prematurely with {proc.returncode}: "
            f"{output[-400:].decode('utf-8', errors='replace')}"
        )
        assert ready, (
            f"interactive launch {cmd} never became ready within {READY_TIMEOUT_S}s: "
            f"{output[-400:].decode('utf-8', errors='replace')}"
        )

        # Positive evidence that a real native interactive Claude process is alive.
        info = ps_info(proc.pid, include_identity=True)
        assert info is not None, f"missing ps entry for live child {proc.pid}"
        assert os.path.basename(info["comm"]) == "claude" or "claude" in info["comm"], (
            f"expected native claude process, got {info}"
        )
        assert info["ppid"] == os.getpid() and info["pgid"] == proc.pid, f"unexpected ancestry: {info}"

        if await_helper:
            helper_deadline = time.monotonic() + HELPER_POLL_S
            while time.monotonic() < helper_deadline and proc.poll() is None:
                tracked = descendants_of(proc.pid, include_identity=True)
                if any(os.path.basename(d["comm"]) == "caffeinate" for d in tracked):
                    break
                drain_ready(master, output)
            assert any(os.path.basename(d["comm"]) == "caffeinate" for d in tracked), (
                f"expected native caffeinate helper before SIGKILL for {cmd}; descendants={tracked}"
            )
        else:
            tracked = descendants_of(proc.pid, include_identity=True)

        if exit_mode == "exit":
            os.write(master, b"/exit\r")
        elif exit_mode == "disconnect":
            os.close(master)
            master = -1
        elif exit_mode == "sigterm":
            os.kill(proc.pid, signal.SIGTERM)
        elif exit_mode == "sigint":
            os.kill(proc.pid, signal.SIGINT)
        elif exit_mode == "sigkill":
            os.kill(proc.pid, signal.SIGKILL)
        else:
            raise ValueError(f"unknown exit_mode: {exit_mode}")

        exit_deadline = time.monotonic() + EXIT_TIMEOUT_S
        while time.monotonic() < exit_deadline and proc.poll() is None:
            if master >= 0:
                if not drain_ready(master, output):
                    time.sleep(0.05)
            else:
                time.sleep(0.05)

        rc = proc.poll()
        assert rc is not None, f"child {proc.pid} failed to exit after {exit_mode} for {cmd}"
        if exit_mode == "exit":
            assert rc == 0, f"expected clean exit (0) after /exit, got {rc} for {cmd}"
        elif exit_mode == "disconnect":
            assert rc in (0, 129, -signal.SIGHUP), f"unexpected disconnect exit code {rc} for {cmd}"
        elif exit_mode == "sigterm":
            assert rc in (0, 143, -signal.SIGTERM), f"unexpected SIGTERM exit code {rc} for {cmd}"
        elif exit_mode == "sigint":
            assert rc in (0, 130, -signal.SIGINT), f"unexpected SIGINT exit code {rc} for {cmd}"
        elif exit_mode == "sigkill":
            assert rc in (-signal.SIGKILL, 137), f"unexpected SIGKILL exit code {rc} for {cmd}"

        settle_deadline = time.monotonic() + POST_EXIT_SETTLE_S
        while time.monotonic() < settle_deadline:
            if is_gone(proc.pid) and not _collect_survivors(proc.pid, tracked) and not pgid_alive(proc.pid):
                break
            time.sleep(0.05)

        assert is_gone(proc.pid), f"child {proc.pid} still present after {exit_mode} for {cmd}"
        survivors = _collect_survivors(proc.pid, tracked)
        pg_alive = pgid_alive(proc.pid)
        if exit_mode != "sigkill":
            assert not survivors, f"lingering descendants after {exit_mode} for {cmd}: {survivors}"
            assert not pg_alive, f"process group {proc.pid} still alive after {exit_mode} for {cmd}"

        assert snapshot(cwd) == proj_before, f"project modified by launch {cmd}"
        return {
            "root_pid": proc.pid,
            "pre_tracked": tracked,
            "survivors": survivors,
            "pgid_alive": pg_alive,
            "reqs": srv.since(req_start),
        }
    finally:
        if slave >= 0:
            os.close(slave)
        if master >= 0:
            os.close(master)
        extra = descendants_of(proc.pid, include_identity=True) if proc is not None else []
        if proc is not None and proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)
        if proc is not None:
            seen_clean: set[int] = set()
            for p in tracked + extra:
                pid = p["pid"]
                if pid in seen_clean:
                    continue
                seen_clean.add(pid)
                reap_owned_pid(p, proc.pid)
            assert not pgid_alive(proc.pid), f"owned pgid {proc.pid} still alive after cleanup"


def main() -> None:
    def _on_alarm(signum, frame):
        raise TimeoutError(f"cc_cli_launch exceeded {SCRIPT_DEADLINE_S}s deadline")

    signal.signal(signal.SIGALRM, _on_alarm)
    signal.alarm(SCRIPT_DEADLINE_S)
    try:
        with (
            tempfile.TemporaryDirectory(prefix="harnctl-cu-launch-") as tmp,
            LocalMessagesServer() as srv,
        ):
            root = Path(tmp).resolve()
            project = root / "project"
            project.mkdir()
            (project / "marker.txt").write_text("keep-unchanged\n", encoding="utf-8")
            home = root / "home"
            home.mkdir()
            config = root / ".claude"
            config.mkdir()

            trace_file = TRACE_ARG if TRACE_ARG is not None else root / "trace.jsonl"
            if not trace_file.exists():
                trace_file.touch(mode=0o600)

            env = {
                "PATH": os.environ["PATH"],
                "HOME": str(home),
                "XDG_CONFIG_HOME": str(home),
                "XDG_CACHE_HOME": str(home),
                "CLAUDE_CONFIG_DIR": str(config),
                "TMPDIR": str(root),
                "ANTHROPIC_AUTH_TOKEN": "local-test",
                "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{srv.port}",
                "DISABLE_AUTOUPDATER": "1",
                "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
                "TERM": "xterm-256color",
            }
            revision = resolve_revision(env, project)
            (config / ".claude.json").write_text(
                json.dumps(
                    {
                        "hasCompletedOnboarding": True,
                        "theme": "dark",
                        "lastOnboardingVersion": revision,
                        "projects": {str(project): {"hasTrustDialogAccepted": True}},
                    }
                ),
                encoding="utf-8",
            )
            cli = [str(BINARY), "claude", f"--trace={trace_file}"]

            # 1. Bare interactive launch -> prompt visible, native claude alive, normal /exit and SIGINT, gone.
            res_bare = run_interactive_launch(
                [*cli, "cli", "launch"], cwd=project, env=env, srv=srv, expect_prompt=False, exit_mode="exit"
            )
            assert res_bare["reqs"] == [], f"bare launch unexpectedly sent model requests: {res_bare['reqs']}"
            res_sigint = run_interactive_launch(
                [*cli, "cli", "launch"], cwd=project, env=env, srv=srv, expect_prompt=False, exit_mode="sigint"
            )
            assert res_sigint["reqs"] == [], f"bare launch unexpectedly sent model requests: {res_sigint['reqs']}"

            # 2. Seed baseline source session (default model/effort) -> SIGTERM interruption.
            res_source = run_interactive_launch(
                [*cli, "cli", "launch", "--prompt", "SOURCE_SEED_PROMPT_BETA"],
                cwd=project,
                env=env,
                srv=srv,
                expect_prompt=True,
                exit_mode="sigterm",
            )
            reqs_source = res_source["reqs"]
            assert "SOURCE_SEED_PROMPT_BETA" in json.dumps(reqs_source[0].get("messages")), reqs_source
            default_model = reqs_source[0].get("model")
            default_effort = reqs_source[0].get("output_config", {}).get("effort")
            tmap1 = {p.stem: p for p in (config / "projects").glob("*/*.jsonl")}
            assert len(tmap1) == 1, tmap1
            source_sid, source_path = next(iter(tmap1.items()))

            # 3. Seed peer session exercising --model, --effort, --permission-mode, --prompt -> PTY disconnect.
            target_model = "claude-sonnet-4-6" if default_model != "claude-sonnet-4-6" else "claude-opus-4-6"
            target_effort = "low" if default_effort != "low" else "medium"
            res_peer = run_interactive_launch(
                [
                    *cli,
                    "cli",
                    "launch",
                    "--model",
                    target_model,
                    "--effort",
                    target_effort,
                    "--permission-mode",
                    "plan",
                    "--prompt",
                    "PEER_SEED_PROMPT_ALPHA",
                ],
                cwd=project,
                env=env,
                srv=srv,
                expect_prompt=True,
                exit_mode="disconnect",
            )
            reqs_peer = res_peer["reqs"]
            assert reqs_peer and reqs_peer[0].get("model") == target_model, reqs_peer
            assert reqs_peer[0].get("output_config", {}).get("effort") == target_effort, reqs_peer
            assert "PEER_SEED_PROMPT_ALPHA" in json.dumps(reqs_peer[0].get("messages")), reqs_peer
            tmap2 = {p.stem: p for p in (config / "projects").glob("*/*.jsonl")}
            peer_candidates = [sid for sid in tmap2 if sid != source_sid]
            assert len(peer_candidates) == 1, tmap2
            peer_sid = peer_candidates[0]
            peer_path = tmap2[peer_sid]
            peer_rows = [json.loads(line) for line in peer_path.read_text(encoding="utf-8").splitlines() if line.strip()]
            assert any(row.get("permissionMode") == "plan" for row in peer_rows), peer_rows
            peer_bytes = peer_path.read_bytes()

            # 4. --setting-sources "", --settings, --tools, --system-prompt -> PTY disconnect.
            # User settings sets a distinct model; override settings sets effortLevel so both flags are independently proven.
            blocked_user_model = "claude-haiku-4-5-20251001" if default_model != "claude-haiku-4-5-20251001" else "claude-opus-4-6"
            user_settings = config / "settings.json"
            user_settings.write_text(json.dumps({"model": blocked_user_model}), encoding="utf-8")
            override_settings = root / "override-settings.json"
            override_settings.write_text(json.dumps({"effortLevel": target_effort}), encoding="utf-8")
            try:
                res_cfg = run_interactive_launch(
                    [
                        *cli,
                        "cli",
                        "launch",
                        "--setting-sources",
                        "",
                        "--settings",
                        str(override_settings),
                        "--tools",
                        "Read,Grep",
                        "--system-prompt",
                        "SYS_REPLACE_MARKER_GAMMA",
                        "--prompt",
                        "SETTINGS_TOOLS_PROMPT",
                    ],
                    cwd=project,
                    env=env,
                    srv=srv,
                    expect_prompt=True,
                    exit_mode="disconnect",
                )
                reqs_cfg = res_cfg["reqs"]
                assert reqs_cfg[0].get("model") != blocked_user_model, (
                    f"--setting-sources '' failed to suppress user settings: {reqs_cfg[0].get('model')}"
                )
                assert reqs_cfg[0].get("output_config", {}).get("effort") == target_effort, (
                    f"--settings failed to apply effortLevel: {reqs_cfg[0].get('output_config')}"
                )
                assert tool_names(reqs_cfg) - {"DeferredToolPlaceholder"} == {"Read", "Grep"}, tool_names(reqs_cfg)
                sys_cfg = system_text(reqs_cfg)
                assert "SYS_REPLACE_MARKER_GAMMA" in sys_cfg and DEFAULT_SYSTEM_MARKER not in sys_cfg, sys_cfg
            finally:
                user_settings.unlink(missing_ok=True)

            # 5. Matched direct vs wrapped SIGKILL parity + --disallowed-tools + --append-system-prompt.
            res_direct = run_interactive_launch(
                [
                    CLAUDE_BIN,
                    "--append-system-prompt",
                    "SYS_APPEND_MARKER_DELTA",
                    "--disallowedTools=Bash,Edit",
                    "--",
                    "DENY_APPEND_PROMPT",
                ],
                cwd=project,
                env=env,
                srv=srv,
                expect_prompt=True,
                exit_mode="sigkill",
                await_helper=True,
            )
            direct_sigs = _normalize_sigkill_survivors(
                res_direct["root_pid"], res_direct["pre_tracked"], res_direct["survivors"]
            )

            res_wrapped = run_interactive_launch(
                [
                    *cli,
                    "cli",
                    "launch",
                    "--disallowed-tools",
                    "Bash,Edit",
                    "--append-system-prompt",
                    "SYS_APPEND_MARKER_DELTA",
                    "--prompt",
                    "DENY_APPEND_PROMPT",
                ],
                cwd=project,
                env=env,
                srv=srv,
                expect_prompt=True,
                exit_mode="sigkill",
                await_helper=True,
            )
            wrapped_sigs = _normalize_sigkill_survivors(
                res_wrapped["root_pid"], res_wrapped["pre_tracked"], res_wrapped["survivors"]
            )
            assert wrapped_sigs == direct_sigs, (
                f"wrapped SIGKILL survivors diverged from direct native claude: "
                f"wrapped={wrapped_sigs} direct={direct_sigs}"
            )
            for label, reqs_deny in (("direct", res_direct["reqs"]), ("wrapped", res_wrapped["reqs"])):
                deny_tools = tool_names(reqs_deny)
                assert {"Read", "Write"}.issubset(deny_tools) and deny_tools.isdisjoint({"Bash", "Edit"}), (
                    label,
                    deny_tools,
                )
                sys_deny = system_text(reqs_deny)
                assert DEFAULT_SYSTEM_MARKER in sys_deny and "SYS_APPEND_MARKER_DELTA" in sys_deny, (label, sys_deny)

            # 6. --system-prompt-file and --append-system-prompt-file -> normal /exit.
            prompt_dir = root / "prompt dir"
            prompt_dir.mkdir()
            sys_file = prompt_dir / "replace prompt.txt"
            sys_file.write_text("SYS_FILE_MARKER_EPSILON\n", encoding="utf-8")
            append_file = prompt_dir / "append prompt.txt"
            append_file.write_text("SYS_APPEND_FILE_MARKER_ZETA\n", encoding="utf-8")

            reqs_sf = run_interactive_launch(
                [*cli, "cli", "launch", "--system-prompt-file", str(sys_file), "--prompt", "SYS_FILE_PROMPT"],
                cwd=project,
                env=env,
                srv=srv,
                expect_prompt=True,
                exit_mode="exit",
            )["reqs"]
            sys_sf = system_text(reqs_sf)
            assert "SYS_FILE_MARKER_EPSILON" in sys_sf and DEFAULT_SYSTEM_MARKER not in sys_sf, sys_sf

            reqs_af = run_interactive_launch(
                [*cli, "cli", "launch", "--append-system-prompt-file", str(append_file), "--prompt", "APPEND_FILE_PROMPT"],
                cwd=project,
                env=env,
                srv=srv,
                expect_prompt=True,
                exit_mode="exit",
            )["reqs"]
            sys_af = system_text(reqs_af)
            assert DEFAULT_SYSTEM_MARKER in sys_af and "SYS_APPEND_FILE_MARKER_ZETA" in sys_af, sys_af

            # 7. --resume (peer untouched) and --fork-session + --session-id (source & peer untouched).
            reqs_resume = run_interactive_launch(
                [*cli, "cli", "launch", "--resume", source_sid, "--prompt", "RESUMED_TURN_ETA"],
                cwd=project,
                env=env,
                srv=srv,
                expect_prompt=True,
                exit_mode="exit",
            )["reqs"]
            resumed_msgs = json.dumps(reqs_resume[0].get("messages"))
            assert "SOURCE_SEED_PROMPT_BETA" in resumed_msgs and "RESUMED_TURN_ETA" in resumed_msgs, resumed_msgs
            assert peer_path.read_bytes() == peer_bytes, "peer transcript mutated by --resume"

            source_bytes_before_fork = source_path.read_bytes()
            fork_sid = str(uuid.uuid4())
            reqs_fork = run_interactive_launch(
                [
                    *cli,
                    "cli",
                    "launch",
                    "--resume",
                    source_sid,
                    "--fork-session",
                    "--session-id",
                    fork_sid,
                    "--prompt",
                    "FORKED_TURN_THETA",
                ],
                cwd=project,
                env=env,
                srv=srv,
                expect_prompt=True,
                exit_mode="sigterm",
            )["reqs"]
            forked_msgs = json.dumps(reqs_fork[0].get("messages"))
            assert "SOURCE_SEED_PROMPT_BETA" in forked_msgs and "FORKED_TURN_THETA" in forked_msgs, forked_msgs
            tmap3 = {p.stem: p for p in (config / "projects").glob("*/*.jsonl")}
            assert fork_sid in tmap3, f"expected forked transcript {fork_sid} in {sorted(tmap3)}"
            assert source_path.read_bytes() == source_bytes_before_fork, "source transcript mutated by --fork-session"
            assert peer_path.read_bytes() == peer_bytes, "peer transcript mutated by --fork-session"

            # 8. Fresh baseline launch after all controls: verify no prior overrides leaked.
            reqs_fresh = run_interactive_launch(
                [*cli, "cli", "launch", "--prompt", "FRESH_BASELINE_IOTA"],
                cwd=project,
                env=env,
                srv=srv,
                expect_prompt=True,
                exit_mode="exit",
            )["reqs"]
            fresh_sys = system_text(reqs_fresh)
            fresh_tools = tool_names(reqs_fresh)
            assert DEFAULT_SYSTEM_MARKER in fresh_sys
            for leaked in (
                "SYS_REPLACE_MARKER_GAMMA",
                "SYS_APPEND_MARKER_DELTA",
                "SYS_FILE_MARKER_EPSILON",
                "SYS_APPEND_FILE_MARKER_ZETA",
            ):
                assert leaked not in fresh_sys, f"leaked system prompt {leaked}"
            assert {"Read", "Edit", "Write", "Bash"}.issubset(fresh_tools), fresh_tools

            # 9. Verify no leaked background agents in the isolated config dir.
            agents_res = subprocess.run(
                [*cli, "cli", "agents", "--all"],
                cwd=project,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=10,
                check=True,
            )
            assert json.loads(agents_res.stdout)["result"] == [], agents_res.stdout

            # 10. Negative pre-launch checks fail closed without spawning Claude or hitting API.
            proj_before = snapshot(project)
            req_before = srv.snapshot_len()
            for bad in (
                ["--session-id", str(uuid.uuid4())],
                ["--tools", "Read", "--disallowed-tools", "Read"],
                ["--setting-sources", "invalid"],
                ["--settings", str(root / "missing-settings.json")],
            ):
                res = subprocess.run(
                    [*cli, "cli", "launch", *bad],
                    cwd=project,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    text=True,
                    timeout=10,
                )
                assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout, res.stderr)
            assert srv.snapshot_len() == req_before
            assert snapshot(project) == proj_before
            assert not srv.other_reqs, f"unexpected loopback endpoints hit: {srv.other_reqs}"

            # 11. Verify trace receipts cover launch and every declared control.
            entries = [
                json.loads(line)
                for line in trace_file.read_text(encoding="utf-8").splitlines()
                if line.strip()
            ]
            launch_receipts = [
                e
                for e in entries
                if e.get("harness") == "claude"
                and e.get("namespace") == "cli"
                and e.get("binding") == "launch"
                and e.get("implementation") == "cli"
                and e.get("outcome") == "handoff_requested"
            ]
            assert launch_receipts, f"missing launch receipts in {entries}"
            seen_controls = {c for r in launch_receipts for c in r.get("controls", [])}
            expected_controls = set(MEMBERS) - {"launch"}
            missing_controls = expected_controls - seen_controls
            assert not missing_controls, f"missing control receipts: {sorted(missing_controls)}"
    finally:
        signal.alarm(0)


if __name__ == "__main__":
    main()
