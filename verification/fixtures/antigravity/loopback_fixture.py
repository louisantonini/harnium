"""Shared isolated home, loopback Gemini server, and owned-process helpers for Antigravity cleanup checks."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import select
import signal
import subprocess
import threading
import time

UUID_RE = re.compile(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")
TS_RE = re.compile(r"\d{8}_\d{6}(?:-\d+)?")
CRASH_RE = re.compile(r"crash_\d+_")


class _ReusableServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


class HoldableGeminiServer:
    """Loopback Gemini SSE server with optional request gating and usage capture."""

    def __init__(self, response_text: str = "OK", usage: dict | None = None):
        self.response_text = response_text
        self.usage = usage or {"promptTokenCount": 8, "candidatesTokenCount": 2, "totalTokenCount": 10}
        self.hold = False
        self.hold_all = False
        self.requests: list[tuple[str, dict | str]] = []
        self.entered = threading.Event()
        self.release = threading.Event()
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
                if outer.hold and (outer.hold_all or "flash-lite" not in self.path):
                    outer.entered.set()
                    outer.release.wait(timeout=20)
                chunk = {
                    "candidates": [
                        {"content": {"parts": [{"text": outer.response_text}], "role": "model"}, "finishReason": "STOP", "index": 0}
                    ],
                    "usageMetadata": outer.usage,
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
        self.release.set()
        self._server.shutdown()
        self._server.server_close()


def isolated_env(home: Path, tmp: Path, *, base_url: str | None = None, term: str | None = None) -> dict[str, str]:
    env = {
        "PATH": os.environ["PATH"],
        "HOME": str(home),
        "XDG_CONFIG_HOME": str(home),
        "XDG_CACHE_HOME": str(home),
        "TMPDIR": str(tmp),
        "BROWSER": "/usr/bin/false",
        "GEMINI_API_KEY": "dummy-test-key",
        "HTTP_PROXY": "http://127.0.0.1:1",
        "HTTPS_PROXY": "http://127.0.0.1:1",
        "ALL_PROXY": "http://127.0.0.1:1",
        "NO_PROXY": "127.0.0.1,localhost",
    }
    if base_url:
        env["GOOGLE_GEMINI_BASE_URL"] = base_url
        env["GEMINI_API_BASE_URL"] = base_url
    if term:
        env["TERM"] = term
    return env


def seed_gemini_cli_home(home: Path) -> Path:
    cli_dir = home / ".gemini" / "antigravity-cli"
    cache_dir = cli_dir / "cache"
    cache_dir.mkdir(parents=True, exist_ok=True)
    (cli_dir / "settings.json").write_text(json.dumps({"modelProvider": "gemini"}), encoding="utf-8")
    (cache_dir / "onboarding.json").write_text(
        json.dumps({"consumerOnboardingComplete": True, "enterpriseOnboardingComplete": True, "onboardingComplete": True}),
        encoding="utf-8",
    )
    return cli_dir


def init_dummy_auth(env: dict[str, str], home: Path | str = "/var/empty") -> None:
    with subprocess.Popen(
        ["agy", "acp", "--disable-telemetry"],
        cwd=home,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        bufsize=0,
    ) as proc:
        try:
            for req_id, method, params in (
                (1, "initialize", {"protocolVersion": 1, "clientCapabilities": {}}),
                (2, "authenticate", {"methodId": "gemini-api-key"}),
            ):
                assert proc.stdin is not None and proc.stdout is not None
                proc.stdin.write((json.dumps({"jsonrpc": "2.0", "id": req_id, "method": method, "params": params}) + "\n").encode())
                deadline = time.monotonic() + 15
                while time.monotonic() < deadline:
                    if select.select([proc.stdout], [], [], max(0.05, deadline - time.monotonic()))[0]:
                        line = proc.stdout.readline().decode()
                        if line and json.loads(line).get("id") == req_id:
                            break
                else:
                    raise TimeoutError(f"agy acp {method} timed out")
        finally:
            if proc.stdin:
                proc.stdin.close()
            if proc.poll() is None:
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)


def process_table() -> list[dict]:
    res = subprocess.run(["ps", "-axo", "pid=,ppid=,pgid=,stat=,command="], capture_output=True, text=True, timeout=5)
    if res.returncode != 0:
        return []
    rows = []
    for line in res.stdout.splitlines():
        parts = line.split(None, 4)
        if len(parts) < 5:
            continue
        try:
            rows.append(
                {"pid": int(parts[0]), "ppid": int(parts[1]), "pgid": int(parts[2]), "stat": parts[3], "command": parts[4].strip()}
            )
        except ValueError:
            continue
    return rows


def ps_info(pid: int) -> dict | None:
    res = subprocess.run(["ps", "-p", str(pid), "-o", "pid=,ppid=,pgid=,stat=,command="], capture_output=True, text=True, timeout=5)
    out = res.stdout.strip()
    if res.returncode != 0 or not out:
        return None
    parts = out.split(None, 4)
    if len(parts) < 5:
        return None
    return {"pid": int(parts[0]), "ppid": int(parts[1]), "pgid": int(parts[2]), "stat": parts[3], "command": parts[4].strip()}


def descendants_of(root_pid: int) -> list[dict]:
    rows = process_table()
    by_ppid: dict[int, list[dict]] = {}
    for row in rows:
        by_ppid.setdefault(row["ppid"], []).append(row)
    found, queue, seen = [], list(by_ppid.get(root_pid, [])), {root_pid}
    while queue:
        cur = queue.pop(0)
        if cur["pid"] in seen:
            continue
        seen.add(cur["pid"])
        found.append(cur)
        queue.extend(by_ppid.get(cur["pid"], []))
    return found


def wait_child(proc: subprocess.Popen, fragment: str, timeout: float = 12.0) -> int:
    deadline = time.monotonic() + timeout
    while proc.poll() is None and time.monotonic() < deadline:
        for row in descendants_of(proc.pid):
            if fragment in row["command"]:
                return row["pid"]
        time.sleep(0.02)
    raise AssertionError(f"no child matching {fragment!r} observed for pid {proc.pid}")


def is_gone(pid: int) -> bool:
    try:
        os.kill(pid, 0)
        return False
    except ProcessLookupError:
        return ps_info(pid) is None
    except PermissionError:
        return False


def wait_for_exit(pid: int, timeout: float = 10.0) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if is_gone(pid):
            return
        time.sleep(0.05)
    raise AssertionError(f"owned process {pid} survived caller exit: {ps_info(pid)}")


def pgid_alive(pgid: int) -> bool:
    try:
        os.killpg(pgid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


def wait_pgid_gone(pgid: int, timeout: float = 10.0) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if not pgid_alive(pgid):
            return
        time.sleep(0.05)
    raise AssertionError(f"owned process group {pgid} survived exit")


def terminate_pg(proc: subprocess.Popen, sig: int) -> None:
    if proc.poll() is not None:
        return
    try:
        os.killpg(proc.pid, sig)
    except (ProcessLookupError, PermissionError):
        pass
    try:
        proc.wait(timeout=4)
        return
    except subprocess.TimeoutExpired:
        pass
    try:
        os.killpg(proc.pid, signal.SIGKILL)
    except (ProcessLookupError, PermissionError):
        pass
    proc.wait(timeout=4)


def normalized_home_entries(home: Path, *, ignore_builtin: bool = True, ignore_volatile: bool = True) -> set[str]:
    entries = set()
    for p in home.rglob("*"):
        rel = str(p.relative_to(home))
        if ignore_builtin and (rel == ".gemini/antigravity-cli/builtin" or "/builtin/" in rel):
            continue
        if ignore_volatile and (
            rel.endswith((".db-shm", ".db-wal", ".lock"))
            or "/crashes" in rel
            or "/log/" in rel
            or rel.endswith(".gemini/antigravity-cli/log")
        ):
            continue
        norm = CRASH_RE.sub("crash_<PID>_", TS_RE.sub("<TS>", UUID_RE.sub("<UUID>", rel)))
        entries.add(norm)
    return entries
