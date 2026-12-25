"""Shared loopback, fresh-vs-repeat native write comparison, and bounded process helpers for cleanup/claude."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile
import threading
import time

from verification.fixtures.filesystem_fixture import snapshot

BACKUP_RE = re.compile(r"^\.claude/backups/\.claude\.json\.backup\.\d+$")


def without_usage_cache(tree: dict, config: str) -> dict:
    """Claude can exit before, during or after the built-in plugin's async write."""
    stable = {}
    seen = set()
    for path, entry in tree.items():
        name = str(path)
        if name in (f"{config}/plugins", f"{config}/plugins/store") and entry[3] is None:
            continue
        if re.fullmatch(re.escape(config) + r"/plugins/store/cc-plugin-agents-md_builtin-[0-9a-f]+\.json(?:\.tmp\.[0-9a-f]{8})?", name):
            temporary = ".json.tmp." in name
            assert temporary not in seen, name
            seen.add(temporary)
            if temporary and entry[3] == b"":
                continue
            row = json.loads(entry[3])
            assert set(row) == {"usage-rows-queued"}, (name, row)
            assert re.fullmatch(r"[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12} claude-md-or-agents-md ok",
                                row["usage-rows-queued"]), name
            continue
        stable[path] = entry
    return stable


class _ReusableThreadingHTTPServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


class LoopbackEndpoint:
    """Isolated loopback Anthropic + proxy sink blocking all external network traffic."""

    def __init__(self, *, response_text: str = "local-ok", subagent_probe: str | None = None):
        self.response_text = response_text
        self.subagent_probe = subagent_probe
        self.lock = threading.Lock()
        self.messages_reqs: list[dict] = []
        self.count_tokens_reqs: int = 0
        self.blocked_reqs: list[tuple[str, str]] = []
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
                    with outer.lock:
                        outer.count_tokens_reqs += 1
                    payload = json.dumps({"input_tokens": 12}).encode("utf-8")
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(payload)))
                    self.end_headers()
                    self.wfile.write(payload)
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
                    outer.messages_reqs.append(body)
                    req_num = len(outer.messages_reqs)

                conversation = json.dumps(body.get("messages", []))
                use_agent = (
                    outer.subagent_probe is not None
                    and outer.subagent_probe in conversation
                    and "tool_result" not in conversation
                )

                try:
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Cache-Control", "no-cache")
                    self.send_header("Connection", "close")
                    self.end_headers()

                    def emit(kind: str, **fields):
                        data = json.dumps({"type": kind, **fields})
                        self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode("utf-8"))
                        self.wfile.flush()

                    emit(
                        "message_start",
                        message={
                            "id": f"msg_local_{req_num}",
                            "type": "message",
                            "role": "assistant",
                            "model": body.get("model", "claude-test"),
                            "content": [],
                            "usage": {"input_tokens": 8, "output_tokens": 0},
                        },
                    )
                    if use_agent:
                        emit(
                            "content_block_start",
                            index=0,
                            content_block={"type": "tool_use", "id": "toolu_probe", "name": "Agent", "input": {}},
                        )
                        emit(
                            "content_block_delta",
                            index=0,
                            delta={
                                "type": "input_json_delta",
                                "partial_json": json.dumps(
                                    {
                                        "description": "probe worker",
                                        "prompt": "subagent-turn-jasmine",
                                        "subagent_type": "general-purpose",
                                    }
                                ),
                            },
                        )
                    else:
                        emit("content_block_start", index=0, content_block={"type": "text", "text": ""})
                        emit(
                            "content_block_delta",
                            index=0,
                            delta={"type": "text_delta", "text": outer.response_text},
                        )
                    emit("content_block_stop", index=0)
                    emit(
                        "message_delta",
                        delta={
                            "stop_reason": "tool_use" if use_agent else "end_turn",
                            "stop_sequence": None,
                        },
                        usage={"output_tokens": 1},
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
        self._server.shutdown()
        self._server.server_close()


def make_layout(root: Path) -> tuple[Path, Path, Path, Path]:
    home = root / "home"
    config = root / ".claude"
    project = root / "project"
    tmpdir = root / "tmp"
    for d in (home, config, project, tmpdir):
        d.mkdir(parents=True, exist_ok=True)
    return home, config, project, tmpdir


def build_env(home: Path, config: Path, tmpdir: Path, port: int) -> dict[str, str]:
    proxy = f"http://127.0.0.1:{port}"
    return {
        "PATH": os.environ["PATH"],
        "HOME": str(home),
        "XDG_CONFIG_HOME": str(home),
        "XDG_CACHE_HOME": str(home),
        "CLAUDE_CONFIG_DIR": str(config),
        "TMPDIR": str(tmpdir),
        "ANTHROPIC_AUTH_TOKEN": "local-test",
        "ANTHROPIC_BASE_URL": proxy,
        "HTTP_PROXY": proxy,
        "HTTPS_PROXY": proxy,
        "ALL_PROXY": proxy,
        "NO_PROXY": "127.0.0.1,localhost",
        "DISABLE_AUTOUPDATER": "1",
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": "/dev/null",
        "GIT_CONFIG_COUNT": "1",
        "GIT_CONFIG_KEY_0": f"url.{proxy}/blocked-git/.insteadOf",
        "GIT_CONFIG_VALUE_0": "https://",
    }


def run_bounded(cmd: list[str], *, cwd: Path, env: dict[str, str], timeout: float = 20.0) -> subprocess.CompletedProcess:
    return subprocess.run(
        [str(c) for c in cmd],
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=timeout,
    )


def _normalize_delta(root: Path, before: dict, after: dict) -> dict:
    before_keys = set(before.keys())
    after_keys = set(after.keys())
    added = sorted(after_keys - before_keys)
    removed = sorted(before_keys - after_keys)
    changed = sorted(
        p
        for p in before_keys & after_keys
        if before[p] != after[p]
        and not (
            str(p) == ".claude"
            and before[p][0] == after[p][0]
            and before[p][1] == after[p][1]
            and before[p][3] is None
            and after[p][3] is None
        )
    )
    assert not removed, f"unexpectedly removed paths: {removed}"
    assert not changed, f"unexpectedly modified preexisting paths: {changed}"

    dirs = []
    files = {}
    for rel in added:
        rel_str = str(rel)
        entry = after[rel]
        data = entry[3]
        if data is None:
            norm = ".claude/backups" if rel_str == ".claude/backups" else rel_str
            dirs.append(norm)
            continue
        if rel_str == ".claude/.claude.json":
            parsed = json.loads(data.decode("utf-8"))
            assert set(parsed.keys()) >= {"firstStartTime", "firstStartVersion", "machineID"}, parsed
            norm_json = {k: ("<volatile>" if k in ("firstStartTime", "machineID") else v) for k, v in parsed.items()}
            files[rel_str] = norm_json
        elif BACKUP_RE.match(rel_str):
            parsed = json.loads(data.decode("utf-8"))
            assert set(parsed.keys()) >= {"firstStartTime", "firstStartVersion"}, parsed
            norm_json = {k: ("<volatile>" if k in ("firstStartTime", "machineID") else v) for k, v in parsed.items()}
            files[".claude/backups/.claude.json.backup.<ts>"] = norm_json
        else:
            files[rel_str] = data
    return {"dirs": sorted(dirs), "files": files}


def compare_fresh_and_repeat(
    *,
    binary: Path,
    trace_file: Path,
    port: int,
    native_args: list[str],
    harnctl_args: list[str],
    setup_fn=None,
    env_override: dict[str, str | None] | None = None,
    expected_native_rc: int = 0,
    expected_harnctl_rc: int | None = None,
    compare_outputs=None,
    timeout: float = 20.0,
) -> tuple[subprocess.CompletedProcess, subprocess.CompletedProcess]:
    """Compare fresh-directory and repeat-run writes & outputs between native claude and harnctl."""
    expected_rc = {
        "native": expected_native_rc,
        "harnctl": expected_native_rc if expected_harnctl_rc is None else expected_harnctl_rc,
    }
    results = {}
    deltas = {}
    for kind, cmd_prefix, args in (
        ("native", ["claude"], native_args),
        ("harnctl", [str(binary), "claude", f"--trace={trace_file}"], harnctl_args),
    ):
        with tempfile.TemporaryDirectory(prefix=f"harnctl-cu-{kind}-") as tmp:
            root = Path(tmp).resolve()
            home, config, project, tmpdir = make_layout(root)
            env = build_env(home, config, tmpdir, port)
            if env_override:
                for k, v in env_override.items():
                    if v is None:
                        env.pop(k, None)
                    else:
                        env[k] = v
            cwd = setup_fn(root, home, config, project, tmpdir, env) if setup_fn else project
            before = snapshot(root)
            r1 = run_bounded([*cmd_prefix, *args], cwd=cwd, env=env, timeout=timeout)
            assert r1.returncode == expected_rc[kind], (kind, args, r1.returncode, r1.stdout, r1.stderr)
            after1 = snapshot(root)
            deltas[kind] = _normalize_delta(root, before, after1)

            r2 = run_bounded([*cmd_prefix, *args], cwd=cwd, env=env, timeout=timeout)
            assert r2.returncode == expected_rc[kind], (kind, "repeat", args, r2.returncode, r2.stdout, r2.stderr)
            after2 = snapshot(root)
            assert after2 == after1, f"{kind} repeat run modified filesystem for {args}"
            results[kind] = r1

    assert deltas["harnctl"] == deltas["native"], (
        f"fresh write divergence for {harnctl_args}: harnctl={deltas['harnctl']} native={deltas['native']}"
    )
    # Never write outside .claude on fresh read-only commands.
    for d in deltas["harnctl"]["dirs"]:
        assert d.startswith(".claude"), f"unexpected directory outside .claude: {d}"
    for f in deltas["harnctl"]["files"]:
        assert f.startswith(".claude/"), f"unexpected file outside .claude: {f}"

    if compare_outputs is not None:
        compare_outputs(results["native"], results["harnctl"])
    return results["native"], results["harnctl"]


def assert_no_owned_survivors(pids: list[int]) -> None:
    deadline = time.monotonic() + 3.0
    while time.monotonic() < deadline:
        alive = []
        for pid in pids:
            try:
                os.kill(pid, 0)
                alive.append(pid)
            except ProcessLookupError:
                pass
        if not alive:
            return
        time.sleep(0.05)
    raise AssertionError(f"owned processes still alive: {pids}")


def terminate_owned_proc(proc: subprocess.Popen) -> None:
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=3.0)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=3.0)


def install_deadline(seconds: int = 120) -> None:
    def _on_alarm(signum, frame):
        raise TimeoutError(f"cleanup script exceeded {seconds}s deadline")

    signal.signal(signal.SIGALRM, _on_alarm)
    signal.alarm(seconds)
