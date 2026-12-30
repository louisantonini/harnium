"""Read-only account rate-limits read distinguishes native init via matched direct and repeat runs on loopback."""

MEMBERS = ["protocol.account.rate_limits.read"]

import base64
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading

from verification.fixtures.filesystem_fixture import snapshot

SQLITE_TRANSIENT_SUFFIXES = (".sqlite-shm", ".sqlite-wal")
SQLITE_DB_SUFFIXES = (".sqlite", ".sqlite-shm", ".sqlite-wal")

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None
cli = [str(binary), "codex", *([f"--trace={trace_arg}"] if trace_arg is not None else [])]


def b64url(payload: bytes) -> str:
    return base64.urlsafe_b64encode(payload).rstrip(b"=").decode("ascii")


def fake_jwt(user_id: str, account_id: str, plan_type: str) -> str:
    header = b64url(json.dumps({"alg": "none", "typ": "JWT"}).encode("utf-8"))
    claims = b64url(
        json.dumps(
            {
                "exp": 4102444800,
                "https://api.openai.com/auth": {
                    "chatgpt_user_id": user_id,
                    "chatgpt_account_id": account_id,
                    "chatgpt_plan_type": plan_type,
                },
            }
        ).encode("utf-8")
    )
    return f"{header}.{claims}.fake-sig"


class MockUsageServer:
    def __init__(self):
        self.requests = []
        self.fail_usage = False
        self._lock = threading.Lock()
        self._httpd = None
        self._thread = None

    def start(self):
        owner = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format, *args):
                return

            def do_GET(self):
                with owner._lock:
                    owner.requests.append(self.path)
                    fail_usage = owner.fail_usage
                if self.path.startswith("/backend-api/wham/usage") or self.path.startswith("/api/codex/usage"):
                    if fail_usage:
                        body = json.dumps({"error": "simulated loopback failure"}).encode("utf-8")
                        self.send_response(500)
                        self.send_header("Content-Type", "application/json")
                        self.send_header("Content-Length", str(len(body)))
                        self.end_headers()
                        self.wfile.write(body)
                        return
                    payload = {
                        "account_id": "account-local-123",
                        "user_id": "user-local-123",
                        "plan_type": "pro",
                        "rate_limit": {
                            "allowed": True,
                            "limit_reached": False,
                            "primary_window": {
                                "used_percent": 42,
                                "limit_window_seconds": 3600,
                                "reset_after_seconds": 120,
                                "reset_at": 1735689720,
                            },
                        },
                        "rate_limit_reset_credits": {"available_count": 2},
                    }
                    body = json.dumps(payload).encode("utf-8")
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    return
                if "rate-limit-reset-credits" in self.path:
                    payload = {"credits": [], "available_count": 2, "total_earned_count": 2}
                    body = json.dumps(payload).encode("utf-8")
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    return
                self.send_response(404)
                self.end_headers()

        self._httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._httpd.serve_forever, daemon=True)
        self._thread.start()
        return self

    @property
    def chatgpt_base_url(self) -> str:
        return f"http://127.0.0.1:{self._httpd.server_port}/backend-api/"

    def close(self):
        if self._httpd is not None:
            self._httpd.shutdown()
            self._httpd.server_close()
            self._httpd = None
        if self._thread is not None:
            self._thread.join(timeout=5)
            self._thread = None

    def __enter__(self):
        return self.start()

    def __exit__(self, *exc):
        self.close()


def setup_isolated_root(root: Path, chatgpt_base_url: str):
    home = root / "home"
    codex_home = root / "codex_home"
    tmpdir = root / "tmp"
    project = root / "project"
    xdg = root / "xdg"
    for directory in (
        home,
        codex_home,
        tmpdir,
        project,
        xdg / "config",
        xdg / "cache",
        xdg / "data",
        xdg / "state",
    ):
        directory.mkdir(parents=True, exist_ok=True)
    (project / "note.txt").write_text("keep-unchanged\n", encoding="utf-8")
    (codex_home / "config.toml").write_text(
        "\n".join(
            [
                "check_for_update_on_startup = false",
                'cli_auth_credentials_store = "file"',
                'mcp_oauth_credentials_store = "file"',
                f"chatgpt_base_url = {json.dumps(chatgpt_base_url)}",
                "",
                "[features]",
                "plugins = false",
                "",
                "[analytics]",
                "enabled = false",
                "",
                "[feedback]",
                "enabled = false",
                "",
                "[otel]",
                'exporter = "none"',
                'trace_exporter = "none"',
                'metrics_exporter = "none"',
            ]
        )
        + "\n",
        encoding="utf-8",
    )
    (codex_home / "auth.json").write_text(
        json.dumps(
            {
                "auth_mode": "chatgpt",
                "tokens": {
                    "id_token": fake_jwt("user-local-123", "account-local-123", "pro"),
                    "access_token": "fake-chatgpt-access-token",
                    "refresh_token": "fake-refresh-token",
                    "account_id": "account-local-123",
                },
                "last_refresh": "2099-01-01T00:00:00Z",
            }
        ),
        encoding="utf-8",
    )
    env = {
        "PATH": os.environ["PATH"],
        "HOME": str(home),
        "TMPDIR": str(tmpdir),
        "CODEX_HOME": str(codex_home),
        "CODEX_SQLITE_HOME": str(codex_home),
        "XDG_CONFIG_HOME": str(xdg / "config"),
        "XDG_CACHE_HOME": str(xdg / "cache"),
        "XDG_DATA_HOME": str(xdg / "data"),
        "XDG_STATE_HOME": str(xdg / "state"),
        "HTTP_PROXY": "http://127.0.0.1:1",
        "HTTPS_PROXY": "http://127.0.0.1:1",
        "ALL_PROXY": "http://127.0.0.1:1",
        "NO_PROXY": "127.0.0.1,localhost",
        "http_proxy": "http://127.0.0.1:1",
        "https_proxy": "http://127.0.0.1:1",
        "all_proxy": "http://127.0.0.1:1",
        "no_proxy": "127.0.0.1,localhost",
        "TOKIO_WORKER_THREADS": "2",
        "NO_COLOR": "1",
    }
    return project, codex_home, env


def direct_rate_limits(cwd: Path, env: dict) -> dict:
    proc = subprocess.Popen(
        ["codex", "app-server", "--listen", "stdio://"],
        cwd=cwd,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        text=True,
    )
    assert proc.stdin is not None and proc.stdout is not None
    try:
        proc.stdin.write(
            json.dumps(
                {
                    "id": 1,
                    "method": "initialize",
                    "params": {"clientInfo": {"name": "harnctl-cleanup", "version": "0.1.0"}, "capabilities": None},
                }
            )
            + "\n"
        )
        proc.stdin.flush()
        while True:
            msg = json.loads(proc.stdout.readline())
            if msg.get("id") == 1:
                assert "result" in msg, msg
                break
        proc.stdin.write(json.dumps({"method": "initialized"}) + "\n")
        proc.stdin.write(json.dumps({"id": 2, "method": "account/rateLimits/read", "params": {}}) + "\n")
        proc.stdin.flush()
        while True:
            msg = json.loads(proc.stdout.readline())
            if msg.get("id") == 2:
                assert "result" in msg, msg
                return msg["result"]
    finally:
        try:
            proc.stdin.close()
        except OSError:
            pass
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()


def rel_paths(root: Path) -> set[Path]:
    return {
        p.relative_to(root)
        for p in root.rglob("*")
        if not p.name.endswith(SQLITE_TRANSIENT_SUFFIXES)
    }


def non_sqlite_transient(root: Path) -> dict:
    dir_mtime_ok = {
        Path("tmp"),
        Path("codex_home"),
        Path("codex_home/tmp"),
        Path("codex_home/tmp/arg0-macos"),
    }
    return {
        p: (e[0], e[1], None, e[3]) if p in dir_mtime_ok else e
        for p, e in snapshot(root).items()
        if not str(p).endswith(SQLITE_DB_SUFFIXES)
    }


with MockUsageServer() as server, tempfile.TemporaryDirectory() as t_direct, tempfile.TemporaryDirectory() as t_harnctl:
    d_root = Path(t_direct).resolve()
    h_root = Path(t_harnctl).resolve()
    d_proj, _d_codex, d_env = setup_isolated_root(d_root, server.chatgpt_base_url)
    h_proj, h_codex, h_env = setup_isolated_root(h_root, server.chatgpt_base_url)

    static_dirs = ("home", "project", "xdg")
    h_static_before = {d: snapshot(h_root / d) for d in static_dirs}
    h_auth_before = (h_codex / "auth.json").read_bytes()
    h_config_before = (h_codex / "config.toml").read_bytes()

    direct_res = direct_rate_limits(d_proj, d_env)
    assert direct_res["rateLimits"]["primary"]["usedPercent"] == 42, direct_res

    run1 = subprocess.run(
        [*cli, "app-server", "account", "rate-limits", "--project", str(h_proj)],
        cwd=h_proj,
        env=h_env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=20,
        check=True,
    )
    payload1 = json.loads(run1.stdout)
    assert payload1["meta"]["binding"] == "protocol.account.rate_limits.read"
    assert payload1["result"]["rateLimits"]["primary"]["usedPercent"] == 42
    assert payload1["result"]["rateLimits"]["planType"] == "pro"
    assert server.requests, "expected loopback usage request"

    assert rel_paths(h_root) == rel_paths(d_root)
    assert list((h_root / "tmp").iterdir()) == []
    init_paths = rel_paths(h_root)
    h_non_transient_before = non_sqlite_transient(h_root)
    d_non_transient_before = non_sqlite_transient(d_root)

    direct_rate_limits(d_proj, d_env)
    run2 = subprocess.run(
        [*cli, "app-server", "account", "rate-limits", "--project", str(h_proj), "--exclude-reset-credit-details"],
        cwd=h_proj,
        env=h_env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=20,
        check=True,
    )
    assert json.loads(run2.stdout)["result"]["rateLimits"]["primary"]["usedPercent"] == 42

    server.fail_usage = True
    fail_run = subprocess.run(
        [*cli, "app-server", "account", "rate-limits", "--project", str(h_proj)],
        cwd=h_proj,
        env=h_env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=20,
    )
    assert fail_run.returncode != 0 and not fail_run.stdout

    server.fail_usage = False
    run3 = subprocess.run(
        [*cli, "app-server", "account", "rate-limits", "--project", str(h_proj)],
        cwd=h_proj,
        env=h_env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=20,
        check=True,
    )
    assert json.loads(run3.stdout)["result"]["rateLimits"]["primary"]["usedPercent"] == 42

    assert rel_paths(h_root) == init_paths
    assert non_sqlite_transient(d_root) == d_non_transient_before
    assert non_sqlite_transient(h_root) == h_non_transient_before
    assert {d: snapshot(h_root / d) for d in static_dirs} == h_static_before
    assert list((h_root / "tmp").iterdir()) == []
    assert (h_codex / "auth.json").read_bytes() == h_auth_before
    assert (h_codex / "config.toml").read_bytes() == h_config_before
