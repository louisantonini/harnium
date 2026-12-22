"""Isolated Claude verification for read-only quota retrieval via get_usage control request."""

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
from verification.fixtures.claude.fixture import harnctl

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
                                    "window_extra": "kept",
                                },
                                "seven_day": {
                                    "utilization": 0,
                                    "resets_at": "2030-01-01T00:00:00Z",
                                },
                                "seven_day_sonnet": {
                                    "utilization": 12.25,
                                    "resets_at": "2030-01-02T00:00:00Z",
                                },
                                "future_bucket": {
                                    "utilization": 7.5,
                                },
                                "extra_usage": {
                                    "is_enabled": True,
                                    "monthly_limit": 50000,
                                    "used_credits": 27140.5,
                                    "utilization": 54.28,
                                    "currency": "usd",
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
        plan_res = run_sandboxed(["stream-json", "account", "usage", "--project", str(project)], cwd=root, env=plan_env)
        assert plan_res.returncode == 0, (plan_res.returncode, plan_res.stderr, plan_res.stdout)
        assert plan_res.stderr == "", plan_res.stderr
        assert ("GET", "/api/oauth/usage") in proxy.requests, proxy.requests
        assert all(path != "/v1/messages" for _, path in proxy.requests), proxy.requests

        plan_body = json.loads(plan_res.stdout)
        assert plan_body["meta"] == {
            "harness": "claude",
            "namespace": "stream-json", "binding": "usage",
            "implementation": "stream-json",
            "outcome": "observed",
        }, plan_body
        assert plan_body["result"]["subscription_type"] == "max", plan_body
        assert plan_body["result"]["rate_limits_available"] is True, plan_body
        assert plan_body["result"]["behaviors_skipped"] is True, plan_body
        assert plan_body["result"]["behaviors"] is None, plan_body
        assert isinstance(plan_body["result"]["session"], dict), plan_body
        assert plan_body["result"]["session"]["total_cost_usd"] == 0, plan_body
        assert plan_body["result"]["rate_limits"] == {
            "five_hour": {
                "utilization": 42.5,
                "resets_at": "2030-01-01T00:00:00Z",
                "window_extra": "kept",
            },
            "seven_day": {
                "utilization": 0,
                "resets_at": "2030-01-01T00:00:00Z",
            },
            "seven_day_sonnet": {
                "utilization": 12.25,
                "resets_at": "2030-01-02T00:00:00Z",
            },
            "future_bucket": {
                "utilization": 7.5,
            },
            "extra_usage": {
                "is_enabled": True,
                "monthly_limit": 50000,
                "used_credits": 27140.5,
                "utilization": 54.28,
                "currency": "usd",
            },
        }, plan_body
        assert "model_scoped" not in plan_body["result"]["rate_limits"], plan_body

        # Compare against direct native claude get_usage oracle (both skip_behaviors=true and false).
        native_req = (
            json.dumps({"type": "control_request", "request_id": "init-0", "request": {"subtype": "initialize"}})
            + "\n"
            + json.dumps({"type": "control_request", "request_id": "usage-1", "request": {"subtype": "get_usage", "skip_behaviors": False}})
            + "\n"
        )
        native_proc = subprocess.run(
            [
                "sandbox-exec", "-p", SANDBOX_PROFILE, "claude", "-p",
                "--input-format", "stream-json", "--output-format", "stream-json",
                "--verbose", "--no-session-persistence", "--strict-mcp-config",
                "--setting-sources", "", "--settings", "{}", "--tools", "",
            ],
            cwd=project,
            env=plan_env,
            input=native_req,
            capture_output=True,
            text=True,
            timeout=20.0,
        )
        assert native_proc.returncode == 0, native_proc.stderr
        native_usage = next(
            json.loads(line)["response"]["response"]
            for line in native_proc.stdout.splitlines()
            if line.strip() and json.loads(line).get("type") == "control_response"
            and json.loads(line)["response"].get("request_id") == "usage-1"
        )
        incl_res = run_sandboxed(
            ["stream-json", "account", "usage", "--project", str(project), "--include-behaviors"],
            cwd=root,
            env=plan_env,
        )
        assert incl_res.returncode == 0, (incl_res.returncode, incl_res.stderr)
        incl_body = json.loads(incl_res.stdout)["result"]
        assert incl_body["behaviors_skipped"] is False, incl_body
        assert incl_body["rate_limits"] == native_usage["rate_limits"], (incl_body, native_usage)
        assert incl_body["behaviors"] == native_usage["behaviors"], (incl_body, native_usage)
        assert incl_body["subscription_type"] == native_usage["subscription_type"], (incl_body, native_usage)
        assert incl_body["session"]["model_usage"] == native_usage["session"]["model_usage"]

        # 2. Real isolated no-plan read: ANTHROPIC_API_KEY, rate_limits_available=False, zero API traffic.
        no_plan_env = {
            **base_env,
            "ANTHROPIC_API_KEY": "test-1234",
            "ANTHROPIC_BASE_URL": proxy.proxy_url,
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
        }
        proxy.requests.clear()
        no_plan_res = run_sandboxed(
            ["stream-json", "account", "usage", "--project", str(project)], cwd=root, env=no_plan_env
        )
        assert no_plan_res.returncode == 0, (no_plan_res.returncode, no_plan_res.stderr, no_plan_res.stdout)
        assert no_plan_res.stderr == "", no_plan_res.stderr
        assert proxy.requests == [], f"unexpected network traffic: {proxy.requests}"
        no_plan_body = json.loads(no_plan_res.stdout)
        assert no_plan_body["meta"] == {
            "harness": "claude",
            "namespace": "stream-json", "binding": "usage",
            "implementation": "stream-json",
            "outcome": "observed",
        }, no_plan_body
        assert no_plan_body["result"]["subscription_type"] is None, no_plan_body
        assert no_plan_body["result"]["rate_limits_available"] is False, no_plan_body
        assert no_plan_body["result"]["rate_limits"] is None, no_plan_body
        assert no_plan_body["result"]["behaviors"] is None, no_plan_body
        assert no_plan_body["result"]["behaviors_skipped"] is True, no_plan_body
        assert no_plan_body["result"]["extra"] == {}, no_plan_body
        assert isinstance(no_plan_body["result"]["session"], dict), no_plan_body

        # Also verify without --project and confirm no session transcripts persisted.
        cwd_res = run_sandboxed(["stream-json", "account", "usage"], cwd=project, env=no_plan_env)
        assert cwd_res.returncode == 0, (cwd_res.returncode, cwd_res.stderr)
        cwd_result = json.loads(cwd_res.stdout)["result"]
        assert cwd_result["subscription_type"] is None
        assert cwd_result["rate_limits_available"] is False
        assert cwd_result["rate_limits"] is None
        assert cwd_result["behaviors_skipped"] is True
        assert not (config / "projects").exists() or list((config / "projects").rglob("*.jsonl")) == []

        # 3. Capabilities discovery reports usage implemented and available.
        caps_res = run_sandboxed(["bindings"], cwd=project, env=no_plan_env)
        assert caps_res.returncode == 0, (caps_res.returncode, caps_res.stderr)
        caps = json.loads(caps_res.stdout)["result"]
        assert caps["version_match"], caps["installed_version"]
        assert caps["commands"]["stream-json account usage"] == "usage", caps["commands"]
        usage_cap = caps["interfaces"]["stream-json"]["usage"]
        assert usage_cap["implemented"] is True, usage_cap
        assert usage_cap["available"] is True, usage_cap
        assert usage_cap["command"] == "stream-json account usage", usage_cap
        assert usage_cap["implementation"]["id"] == "stream-json", usage_cap

        # 4. Help and strict input/scope safeguards fail closed.
        help_res = run_sandboxed(["stream-json", "account", "usage", "--help"], cwd=project, env=no_plan_env)
        assert help_res.returncode == 0 and "stream-json account usage" in help_res.stdout, help_res.stdout
        for bad_args in (
            ("--bogus",),
            ("extra-positional",),
            ("--project",),
            ("--project", str(root / "missing-dir")),
            ("--project", str(regular_file)),
            ("--project", str(project), "--project", str(project)),
        ):
            bad = run_sandboxed(["stream-json", "account", "usage", *bad_args], cwd=project, env=no_plan_env)
            assert bad.returncode != 0 and not bad.stdout, (bad_args, bad.returncode, bad.stdout, bad.stderr)
    finally:
        proxy.close()


def main() -> None:
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-cl-quota-") as tmp:
        os.chmod(tmp, 0o700)
        root = Path(tmp).resolve()
        verify_real_cli(root)
    print("Verified Claude get_usage with sandboxed plan and no-plan responses.")


if __name__ == "__main__":
    main()
