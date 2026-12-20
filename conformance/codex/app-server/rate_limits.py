"""Scoped Codex account/rateLimits/read verification over disposable stdio App Server.

Uses disposable temp HOME/CODEX_HOME, fake ChatGPT credentials, and a loopback-only
mock backend HTTP server. Never accesses real accounts or external networks.
"""

MEMBERS = ['protocol.account.rate_limits.read']

import base64
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None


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


def run_cli(args, *, env, cwd):
    return subprocess.run(
        [binary, *args],
        cwd=cwd,
        env=env,
        timeout=30,
        capture_output=True,
        text=True,
    )


def build_isolated_env(root: Path, codex_home: Path) -> dict:
    home = root / "home"
    tmp = root / "tmp"
    xdg = root / "xdg"
    for d in (home, tmp, codex_home, xdg / "config", xdg / "cache", xdg / "data", xdg / "state"):
        d.mkdir(parents=True, exist_ok=True)
    return {
        "PATH": os.environ["PATH"],
        "HOME": str(home),
        "TMPDIR": str(tmp),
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


def write_config(codex_home: Path, chatgpt_base_url: str) -> None:
    codex_home.mkdir(parents=True, exist_ok=True)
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


def write_fake_chatgpt_auth(codex_home: Path) -> None:
    id_token = fake_jwt("user-local-123", "account-local-123", "pro")
    auth = {
        "auth_mode": "chatgpt",
        "tokens": {
            "id_token": id_token,
            "access_token": "fake-chatgpt-access-token",
            "refresh_token": "fake-refresh-token",
            "account_id": "account-local-123",
        },
        "last_refresh": "2099-01-01T00:00:00Z",
    }
    (codex_home / "auth.json").write_text(json.dumps(auth), encoding="utf-8")


def write_fake_api_key_auth(codex_home: Path) -> None:
    auth = {
        "auth_mode": "apikey",
        "OPENAI_API_KEY": "sk-fake-local-key",
    }
    (codex_home / "auth.json").write_text(json.dumps(auth), encoding="utf-8")


class MockUsageServer:
    def __init__(self):
        self.requests = []
        self.fail_usage = False
        self._lock = threading.Lock()
        self._server = None
        self._thread = None

    def start(self):
        owner = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format, *args):
                return

            def do_GET(self):
                with owner._lock:
                    owner.requests.append(
                        (
                            self.path,
                            self.headers.get("authorization"),
                            self.headers.get("chatgpt-account-id"),
                        )
                    )
                    fail_usage = owner.fail_usage

                if self.path.startswith("/api/codex/usage"):
                    if fail_usage:
                        body = json.dumps({"error": "simulated backend failure"}).encode("utf-8")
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
                            "secondary_window": {
                                "used_percent": 7,
                                "limit_window_seconds": 86400,
                                "reset_after_seconds": 43200,
                                "reset_at": 1735693200,
                            },
                        },
                        "spend_control": {
                            "reached": False,
                            "individual_limit": {
                                "source": "workspace_spend_controls",
                                "limit": "25000",
                                "used": "8000",
                                "remaining": "17000",
                                "used_percent": 32,
                                "remaining_percent": 68,
                                "reset_after_seconds": 43200,
                                "reset_at": 1735693200,
                            },
                        },
                        "additional_rate_limits": [
                            {
                                "limit_name": "codex_other",
                                "metered_feature": "codex_other",
                                "rate_limit": {
                                    "allowed": True,
                                    "limit_reached": False,
                                    "primary_window": {
                                        "used_percent": 88,
                                        "limit_window_seconds": 1800,
                                        "reset_after_seconds": 600,
                                        "reset_at": 1735693200,
                                    },
                                },
                            }
                        ],
                        "rate_limit_reset_credits": {"available_count": 2},
                    }
                    body = json.dumps(payload).encode("utf-8")
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    return

                if self.path.startswith("/api/codex/rate-limit-reset-credits"):
                    payload = {
                        "credits": [
                            {
                                "id": "credit-local-1",
                                "reset_type": "codex_rate_limits",
                                "status": "available",
                                "granted_at": "2026-06-17T00:00:00Z",
                                "expires_at": "2026-07-17T00:00:00Z",
                                "title": "Full reset",
                                "description": "Local mock credit",
                            }
                        ],
                        "available_count": 2,
                        "total_earned_count": 2,
                    }
                    body = json.dumps(payload).encode("utf-8")
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    return

                self.send_response(404)
                self.end_headers()

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()
        return self

    @property
    def url(self) -> str:
        host, port = self._server.server_address
        return f"http://{host}:{port}"

    def clear_requests(self):
        with self._lock:
            self.requests.clear()

    def close(self):
        if self._server is not None:
            self._server.shutdown()
            self._server.server_close()
            self._server = None


# 1. Real Codex 0.179.0 read-only account/rateLimits/read against isolated loopback mock backend.
server = MockUsageServer().start()
try:
    with tempfile.TemporaryDirectory(prefix="harnctl-codex-rl-") as tmp:
        root = Path(tmp).resolve()
        codex_home = root / "codex"
        proj = root / "proj"
        proj_link = root / "proj-link"
        regular_file = root / "not-a-dir.txt"
        proj.mkdir()
        proj_link.symlink_to(proj)
        regular_file.write_text("file", encoding="utf-8")

        env = build_isolated_env(root, codex_home)
        write_config(codex_home, server.url)
        write_fake_chatgpt_auth(codex_home)

        trace_file = trace_arg if trace_arg is not None else root / "trace.jsonl"
        if not trace_file.exists():
            trace_file.touch(mode=0o600)

        # Help output works without spawning app-server.
        help_res = run_cli(["codex", "app-server", "account", "rate-limits", "--help"], env=env, cwd=proj)
        assert help_res.returncode == 0, help_res.stderr
        assert "--project <DIR>" in help_res.stdout
        assert "--exclude-reset-credit-details" in help_res.stdout
        assert "--supports-luna-reserve" in help_res.stdout
        assert not help_res.stderr

        # Capabilities discovery advertises protocol.account.rate_limits.read accurately.
        caps = run_cli(["codex", "capabilities"], env=env, cwd=proj)
        assert caps.returncode == 0, caps.stderr
        caps_res = json.loads(caps.stdout)["result"]
        assert caps_res["commands"]["app-server account rate-limits"] == "protocol.account.rate_limits.read"
        entry = caps_res["reference"]["protocol.account.rate_limits.read"]
        assert entry["implemented"] is True
        assert entry["verified"] is True
        assert entry["available"] is True
        assert entry["requires_instance"] is False
        assert entry["interface"] == "App Server (stdio)"

        # Positive: default rate-limits read with trace receipt.
        server.clear_requests()
        default_run = run_cli(
            ["codex", f"--trace={trace_file}", "app-server", "account", "rate-limits"],
            env=env,
            cwd=proj,
        )
        assert default_run.returncode == 0, default_run.stderr
        default_json = json.loads(default_run.stdout)
        assert default_json["meta"] == dict(
            harness="codex",
            capability="protocol.account.rate_limits.read",
            implementation="app-server",
            outcome="observed",
        )
        res = default_json["result"]
        assert res["ordinaryUsageAllowed"] is True
        assert res["accountId"] == "account-local-123"
        assert res["rateLimits"]["limitId"] == "codex"
        assert res["rateLimits"]["planType"] == "pro"
        assert res["rateLimits"]["primary"]["usedPercent"] == 42
        assert res["rateLimits"]["primary"]["windowDurationMins"] == 60
        assert res["rateLimits"]["primary"]["resetsAt"] == 1735689720
        assert res["rateLimits"]["secondary"]["usedPercent"] == 7
        assert res["rateLimits"]["spendControlReached"] is False
        assert res["rateLimits"]["individualLimit"]["limit"] == "25000"
        assert res["rateLimits"]["individualLimit"]["used"] == "8000"
        assert res["rateLimits"]["individualLimit"]["remainingPercent"] == 68
        by_id = res["rateLimitsByLimitId"]
        assert set(by_id.keys()) == {"codex", "codex_other"}
        assert by_id["codex_other"]["primary"]["usedPercent"] == 88
        credits = res["rateLimitResetCredits"]
        assert credits["availableCount"] == 2
        assert len(credits["credits"]) == 1
        assert credits["credits"][0]["id"] == "credit-local-1"
        assert credits["credits"][0]["resetType"] == "codexRateLimits"
        assert credits["credits"][0]["status"] == "available"

        paths = [req[0] for req in server.requests]
        assert any(p.startswith("/api/codex/usage") for p in paths), paths
        assert any(p.startswith("/api/codex/rate-limit-reset-credits") for p in paths), paths
        for _, auth_hdr, acct_hdr in server.requests:
            assert auth_hdr == "Bearer fake-chatgpt-access-token"
            assert acct_hdr == "account-local-123"

        # Positive: --exclude-reset-credit-details skips the detail endpoint and preserves availableCount.
        server.clear_requests()
        no_details = run_cli(
            ["codex", "app-server", "account", "rate-limits", "--exclude-reset-credit-details"],
            env=env,
            cwd=proj,
        )
        assert no_details.returncode == 0, no_details.stderr
        nd_res = json.loads(no_details.stdout)["result"]
        assert nd_res["rateLimitResetCredits"]["availableCount"] == 2
        assert nd_res["rateLimitResetCredits"]["credits"] is None
        nd_paths = [req[0] for req in server.requests]
        assert any(p.startswith("/api/codex/usage") for p in nd_paths), nd_paths
        assert not any(p.startswith("/api/codex/rate-limit-reset-credits") for p in nd_paths), nd_paths

        # Positive: explicit and symlinked --project directories work.
        for target_dir in (proj, proj_link):
            p_res = run_cli(
                ["codex", "app-server", "account", "rate-limits", "--project", str(target_dir)],
                env=env,
                cwd=root,
            )
            assert p_res.returncode == 0, (target_dir, p_res.stderr)
            assert json.loads(p_res.stdout)["result"]["accountId"] == "account-local-123"

        # Negative: invalid --project paths are rejected before spawning app-server.
        server.clear_requests()
        for bad in (
            ["app-server", "account", "rate-limits", "--project", ""],
            ["app-server", "account", "rate-limits", "--project", str(root / "missing-dir")],
            ["app-server", "account", "rate-limits", "--project", str(regular_file)],
        ):
            r = run_cli(["codex", *bad], env=env, cwd=proj)
            assert r.returncode != 0 and not r.stdout, (bad, r.returncode, r.stdout, r.stderr)
        assert server.requests == [], server.requests

        # Negative: backend HTTP 500 surfaces cleanly as an error.
        server.fail_usage = True
        fail_res = run_cli(["codex", "app-server", "account", "rate-limits"], env=env, cwd=proj)
        assert fail_res.returncode != 0 and not fail_res.stdout
        server.fail_usage = False

        # Negative: unauthenticated CODEX_HOME fails cleanly.
        unauth_home = root / "codex-unauth"
        unauth_env = build_isolated_env(root / "u", unauth_home)
        write_config(unauth_home, server.url)
        unauth_res = run_cli(["codex", "app-server", "account", "rate-limits"], env=unauth_env, cwd=proj)
        assert unauth_res.returncode != 0 and not unauth_res.stdout

        # Negative: API-key-only auth fails cleanly (ChatGPT auth required).
        apikey_home = root / "codex-apikey"
        apikey_env = build_isolated_env(root / "k", apikey_home)
        write_config(apikey_home, server.url)
        write_fake_api_key_auth(apikey_home)
        apikey_res = run_cli(["codex", "app-server", "account", "rate-limits"], env=apikey_env, cwd=proj)
        assert apikey_res.returncode != 0 and not apikey_res.stdout

        # Confirm trace file contains observed receipt.
        lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
        assert default_json["meta"] in lines
finally:
    server.close()


# 2. Version gating with a controlled mock codex binary (0.178.0): must reject before spawning app-server.
with tempfile.TemporaryDirectory() as tmp:
    work = Path(tmp).resolve()
    proj = work / "proj"
    proj.mkdir()
    calls = work / "calls.jsonl"
    fake = work / "codex"
    fake.write_text(
        f"""#!{sys.executable}
import json, sys
if sys.argv[1:] == ["--version"]:
    print("codex-cli 0.178.0")
    sys.exit(0)
with open({str(calls)!r}, "a") as fh:
    fh.write(json.dumps(sys.argv[1:]) + "\\n")
sys.exit(99)
"""
    )
    fake.chmod(0o700)
    env = dict(PATH=str(work), HOME=str(work), CODEX_HOME=str(work))

    gated = run_cli(["codex", "app-server", "account", "rate-limits"], env=env, cwd=proj)
    assert gated.returncode != 0 and not gated.stdout
    assert not calls.exists(), "version-gated account rate-limits must not spawn codex app-server"

print("Codex account/rateLimits/read isolated verification passed.")
