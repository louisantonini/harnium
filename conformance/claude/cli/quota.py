"""Isolated Claude 2.1.332 verification for read-only quota retrieval via get_usage control request."""

MEMBERS = ['usage']

import json
import os
from pathlib import Path
import socketserver
import ssl
import subprocess
import sys
import tempfile
import threading

sys.dont_write_bytecode = True
from fixture import harnctl

SANDBOX_PROFILE = (
    '(version 1)(allow default)(deny network-outbound)'
    '(allow network-outbound (remote tcp "localhost:*"))'
)


class FakeAnthropicTlsProxy:
    def __init__(self, cert_path: Path, key_path: Path):
        self.requests = []
        self.ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.ctx.load_cert_chain(str(cert_path), str(key_path))
        owner = self

        class Handler(socketserver.StreamRequestHandler):
            def handle(self):
                first = self.rfile.readline()
                parts = first.split()
                if len(parts) < 2:
                    return
                owner.requests.append(("CONNECT", parts[1].decode("ascii", "replace")))
                if parts[:2] != [b"CONNECT", b"api.anthropic.com:443"]:
                    self.wfile.write(b"HTTP/1.1 403 Forbidden\r\n\r\n")
                    return
                while self.rfile.readline().strip():
                    pass
                self.wfile.write(b"HTTP/1.1 200 Connection established\r\n\r\n")
                with owner.ctx.wrap_socket(self.request, server_side=True) as tls:
                    reader = tls.makefile("rb")
                    line = reader.readline()
                    req_parts = line.split()
                    if len(req_parts) < 2:
                        return
                    method = req_parts[0].decode("ascii", "replace")
                    target = req_parts[1].decode("ascii", "replace")
                    owner.requests.append((method, target))
                    while reader.readline().strip():
                        pass
                    if method == "GET" and target.startswith("/api/oauth/usage"):
                        payload = json.dumps(
                            {
                                "five_hour": {
                                    "utilization": 42.5,
                                    "resets_at": "2030-01-01T00:00:00Z",
                                },
                                "seven_day": {
                                    "utilization": 20,
                                    "resets_at": "2030-01-01T00:00:00Z",
                                },
                                "seven_day_sonnet": {
                                    "utilization": 12,
                                    "resets_at": "2030-01-02T00:00:00Z",
                                },
                                "extra_usage": {
                                    "is_enabled": True,
                                    "monthly_limit": 50000,
                                    "used_credits": 27140,
                                    "utilization": 54,
                                    "currency": "USD",
                                },
                            }
                        ).encode("utf-8")
                    elif method == "GET" and target.startswith("/api/oauth/profile"):
                        payload = json.dumps(
                            {
                                "account": {
                                    "uuid": "a" * 32,
                                    "email": "local@example.invalid",
                                    "display_name": "Example",
                                },
                                "organization": {
                                    "uuid": "b" * 32,
                                    "organization_type": "claude_max",
                                    "rate_limit_tier": "default_claude_max_5x",
                                    "has_extra_usage_enabled": False,
                                },
                            }
                        ).encode("utf-8")
                    else:
                        tls.sendall(
                            b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                        )
                        return
                    tls.sendall(
                        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n"
                        b"Connection: close\r\nContent-Length: "
                        + str(len(payload)).encode("ascii")
                        + b"\r\n\r\n"
                        + payload
                    )

        self._server = socketserver.ThreadingTCPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    @property
    def proxy_url(self) -> str:
        host, port = self._server.server_address
        return f"http://{host}:{port}"

    def close(self) -> None:
        self._server.shutdown()
        self._server.server_close()


def run_sandboxed(args, *, cwd: Path, env: dict, timeout: float = 20.0) -> subprocess.CompletedProcess:
    return subprocess.run(
        ["sandbox-exec", "-p", SANDBOX_PROFILE, *harnctl, *args],
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        timeout=timeout,
        text=True,
    )


def verify_real_cli(root: Path) -> None:
    home = root / "home"
    config = root / "config"
    tmp = root / "tmp"
    project = root / "project"
    tls_dir = root / "tls"
    regular_file = root / "not-a-dir.txt"
    for d in (home, config, tmp, project, tls_dir):
        d.mkdir(mode=0o700, exist_ok=True)
    regular_file.write_text("file", encoding="utf-8")

    crt = tls_dir / "crt"
    key = tls_dir / "key"
    subprocess.run(
        [
            "openssl",
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-keyout",
            str(key),
            "-out",
            str(crt),
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=api.anthropic.com",
            "-addext",
            "subjectAltName=DNS:api.anthropic.com",
        ],
        cwd=tls_dir,
        check=True,
        capture_output=True,
    )

    proxy = FakeAnthropicTlsProxy(crt, key)
    try:
        base_env = {
            "PATH": os.environ["PATH"],
            "HOME": str(home),
            "TMPDIR": str(tmp),
            "CLAUDE_CONFIG_DIR": str(config),
            "HTTP_PROXY": proxy.proxy_url,
            "HTTPS_PROXY": proxy.proxy_url,
            "ALL_PROXY": proxy.proxy_url,
            "NODE_EXTRA_CA_CERTS": str(crt),
            "DISABLE_AUTOUPDATER": "1",
            "CI": "true",
        }

        # 1. Positive real CLI check: fake OAuth credentials + sandbox-exec localhost-only network + TLS CONNECT proxy.
        plan_env = {
            **base_env,
            "CLAUDE_CODE_OAUTH_TOKEN": "fixture-only",
            "CLAUDE_CODE_OAUTH_SCOPES": "user:profile user:inference",
            "CLAUDE_CODE_SUBSCRIPTION_TYPE": "max",
        }
        proxy.requests.clear()
        plan_res = run_sandboxed(["cli", "account", "usage", "--project", str(project)], cwd=root, env=plan_env)
        assert plan_res.returncode == 0, (plan_res.returncode, plan_res.stderr, plan_res.stdout)
        assert plan_res.stderr == "", plan_res.stderr
        assert ("GET", "/api/oauth/usage") in proxy.requests, proxy.requests
        assert all(path != "/v1/messages" for _, path in proxy.requests), proxy.requests

        plan_body = json.loads(plan_res.stdout)
        assert plan_body["meta"] == {
            "harness": "claude",
            "capability": "usage",
            "implementation": "cli",
            "outcome": "observed",
        }, plan_body
        assert plan_body["result"] == {
            "subscription_type": "max",
            "rate_limits_available": True,
            "rate_limits": {
                "five_hour": {"utilization_percent": 43, "resets_at": "2030-01-01T00:00:00Z"},
                "seven_day": {"utilization_percent": 20, "resets_at": "2030-01-01T00:00:00Z"},
                "seven_day_oauth_apps": None,
                "seven_day_opus": None,
                "seven_day_sonnet": {
                    "utilization_percent": 12,
                    "resets_at": "2030-01-02T00:00:00Z",
                },
                "model_scoped": [],
                "extra_usage": {
                    "is_enabled": True,
                    "monthly_limit_cents": 50000,
                    "used_credits_cents": 27140,
                    "utilization_percent": 54,
                    "currency": "USD",
                },
            },
        }, plan_body

        # 2. Real isolated no-plan read: ANTHROPIC_API_KEY, rate_limits_available=False, zero API traffic.
        no_plan_env = {
            **base_env,
            "ANTHROPIC_API_KEY": "test-1234",
            "ANTHROPIC_BASE_URL": proxy.proxy_url,
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
        }
        proxy.requests.clear()
        no_plan_res = run_sandboxed(
            ["cli", "account", "usage", "--project", str(project)], cwd=root, env=no_plan_env
        )
        assert no_plan_res.returncode == 0, (no_plan_res.returncode, no_plan_res.stderr, no_plan_res.stdout)
        assert no_plan_res.stderr == "", no_plan_res.stderr
        assert proxy.requests == [], f"unexpected network traffic: {proxy.requests}"
        no_plan_body = json.loads(no_plan_res.stdout)
        assert no_plan_body["meta"] == {
            "harness": "claude",
            "capability": "usage",
            "implementation": "cli",
            "outcome": "observed",
        }, no_plan_body
        assert no_plan_body["result"] == {
            "subscription_type": None,
            "rate_limits_available": False,
            "rate_limits": None,
        }, no_plan_body

        # Also verify without --project and confirm no session transcripts persisted.
        cwd_res = run_sandboxed(["cli", "account", "usage"], cwd=project, env=no_plan_env)
        assert cwd_res.returncode == 0, (cwd_res.returncode, cwd_res.stderr)
        assert json.loads(cwd_res.stdout)["result"] == no_plan_body["result"]
        assert not (config / "projects").exists() or list((config / "projects").rglob("*.jsonl")) == []

        # 3. Capabilities discovery reports usage implemented, available, and verified via this test.
        caps_res = run_sandboxed(["capabilities"], cwd=project, env=no_plan_env)
        assert caps_res.returncode == 0, (caps_res.returncode, caps_res.stderr)
        caps = json.loads(caps_res.stdout)["result"]
        assert caps["version_match"], caps["installed_version"]
        assert caps["commands"]["cli account usage"] == "usage", caps["commands"]
        usage_cap = caps["reference"]["usage"]
        assert usage_cap["implemented"] is True, usage_cap
        assert usage_cap["verified"] is True, usage_cap
        assert usage_cap["available"] is True, usage_cap
        assert usage_cap["command"] == "cli account usage", usage_cap
        assert usage_cap["implementation"]["id"] == "cli", usage_cap
        assert usage_cap["implementation"]["test"] == "tests/claude_quota.py", usage_cap

        # 4. Help and strict input/scope safeguards fail closed.
        help_res = run_sandboxed(["cli", "account", "usage", "--help"], cwd=project, env=no_plan_env)
        assert help_res.returncode == 0 and "cli account usage" in help_res.stdout, help_res.stdout
        for bad_args in (
            ("--bogus",),
            ("extra-positional",),
            ("--project",),
            ("--project", str(root / "missing-dir")),
            ("--project", str(regular_file)),
            ("--project", str(project), "--project", str(project)),
        ):
            bad = run_sandboxed(["cli", "account", "usage", *bad_args], cwd=project, env=no_plan_env)
            assert bad.returncode != 0 and not bad.stdout, (bad_args, bad.returncode, bad.stdout, bad.stderr)
    finally:
        proxy.close()


def verify_fail_closed_responses(root: Path) -> None:
    mock_dir = root / "mock"
    mock_dir.mkdir(mode=0o700)
    fake_claude = mock_dir / "claude"
    fake_claude.write_text(
        """#!/usr/bin/env python3
import json, os, sys
mode = os.environ.get("MOCK_QUOTA_MODE", "error")
if sys.argv[1:] == ["--version"]:
    print("2.1.332 (Claude Code)")
    sys.exit(0)
print(json.dumps({"type": "control_response", "response": {"subtype": "success", "request_id": "init-0", "response": {}}}))
if mode == "inconsistent":
    print(json.dumps({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": "usage-1",
            "response": {
                "session": {"total_cost_usd": 0, "total_api_duration_ms": 0, "total_duration_ms": 1, "total_lines_added": 0, "total_lines_removed": 0, "model_usage": {}},
                "subscription_type": None,
                "rate_limits_available": False,
                "rate_limits": {"five_hour": {"utilization": 10, "resets_at": "2030-01-01T00:00:00Z"}},
                "behaviors": None
            }
        }
    }))
elif mode == "error":
    print(json.dumps({
        "type": "control_response",
        "response": {"subtype": "error", "request_id": "usage-1", "error": "get_usage failed"}
    }))
""",
        encoding="utf-8",
    )
    fake_claude.chmod(0o700)

    binary = Path(sys.argv[1]).resolve(strict=True)
    mock_env = {
        "PATH": f"{mock_dir}:{os.environ['PATH']}",
        "HOME": str(mock_dir),
        "TMPDIR": str(mock_dir),
        "CLAUDE_CONFIG_DIR": str(mock_dir),
    }
    for mode in ("inconsistent", "error", "missing"):
        bad = subprocess.run(
            ["sandbox-exec", "-p", SANDBOX_PROFILE, str(binary), "claude", "cli", "account", "usage"],
            cwd=mock_dir,
            env={**mock_env, "MOCK_QUOTA_MODE": mode},
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=10,
            text=True,
        )
        assert bad.returncode != 0 and not bad.stdout, (mode, bad.returncode, bad.stdout, bad.stderr)


def main() -> None:
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-cl-quota-") as tmp:
        os.chmod(tmp, 0o700)
        root = Path(tmp).resolve()
        verify_real_cli(root)
        verify_fail_closed_responses(root)
    print(
        "Claude 2.1.332 get_usage quota read verified: real sandboxed plan windows, "
        "no-plan read, input/output safeguards, and fail-closed checks."
    )


if __name__ == "__main__":
    main()
