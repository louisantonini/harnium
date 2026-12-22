"""Focused isolated Claude verification for read-only cli.auth.status (logged-out fake home only)."""

MEMBERS = ['cli.auth.status']

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.dont_write_bytecode = True
from verification.fixtures.claude.fixture import harnctl


class TrafficSink(BaseHTTPRequestHandler):
    hits = []

    def log_message(self, *args):
        pass

    def _record(self, method: str) -> None:
        self.__class__.hits.append((method, self.path))
        self.send_response(500)
        self.end_headers()

    def do_GET(self):
        self._record("GET")

    def do_POST(self):
        self._record("POST")

    def do_CONNECT(self):
        self._record("CONNECT")


def run_test(root: Path, port: int) -> None:
    os.chmod(root, 0o700)
    home = root / "home"
    config = root / "claude-config"
    tmp = root / "tmp"
    home.mkdir(mode=0o700)
    config.mkdir(mode=0o700)
    tmp.mkdir(mode=0o700)

    proxy = f"http://127.0.0.1:{port}"
    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        TMPDIR=str(tmp),
        CLAUDE_CONFIG_DIR=str(config),
        HTTP_PROXY=proxy,
        HTTPS_PROXY=proxy,
        ALL_PROXY=proxy,
        ANTHROPIC_BASE_URL=proxy,
        DISABLE_AUTOUPDATER="1",
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
    )

    def invoke(*args, env_override: dict | None = None, timeout: float = 20.0):
        run_env = env if env_override is None else {**env, **env_override}
        return subprocess.run(
            [*harnctl, *args],
            cwd=root,
            env=run_env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=timeout,
            text=True,
        )

    def native_auth_status(env_override: dict | None = None) -> dict:
        run_env = env if env_override is None else {**env, **env_override}
        proc = subprocess.run(
            ["claude", "auth", "status", "--json"],
            cwd=root,
            env=run_env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=20.0,
            text=True,
        )
        return json.loads(proc.stdout)

    # 1. Verify bindings discovery reports cli.auth.status cleanly.
    caps_proc = invoke("bindings")
    assert caps_proc.returncode == 0, (caps_proc.returncode, caps_proc.stderr)
    caps = json.loads(caps_proc.stdout)["result"]
    assert caps["version_match"], caps["installed_version"]
    auth_cap = caps["interfaces"]["cli"]["cli.auth.status"]
    assert auth_cap["implemented"] is True, auth_cap
    assert auth_cap["available"] is True, auth_cap
    assert auth_cap["command"] == "cli auth status", auth_cap
    assert auth_cap["implementation"]["id"] == "cli", auth_cap

    # 2. Compare logged-out and dummy logged-in / provider states against native oracle.
    expected_keys = {
        "logged_in",
        "auth_method",
        "provider",
        "analytics_disabled",
        "login_expires_at",
        "console_profile_sign_in_offered",
        "redacted",
        "redacted_fields",
    }
    cases = [
        ("logged_out", {}),
        ("oauth_dummy", {"ANTHROPIC_AUTH_TOKEN": "local-dummy-token-secret"}),
        ("bedrock_dummy", {"CLAUDE_CODE_USE_BEDROCK": "1"}),
        ("mantle_dummy", {"CLAUDE_CODE_USE_MANTLE": "1"}),
    ]
    for label, extra_env in cases:
        TrafficSink.hits.clear()
        native_doc = native_auth_status(extra_env)
        status_proc = invoke("cli", "auth", "status", env_override=extra_env)
        assert status_proc.returncode == 0, (label, status_proc.returncode, status_proc.stderr, status_proc.stdout)
        assert status_proc.stderr == "", (label, status_proc.stderr)
        assert TrafficSink.hits == [], f"{label}: unexpected network traffic: {TrafficSink.hits}"

        body = json.loads(status_proc.stdout)
        assert body["meta"] == {
            "harness": "claude",
            "namespace": "cli", "binding": "cli.auth.status",
            "implementation": "cli",
            "outcome": "observed",
        }, (label, body)
        result = body["result"]
        assert set(result.keys()) == expected_keys, (label, result)
        assert result["logged_in"] is native_doc["loggedIn"], (label, result, native_doc)
        assert result["auth_method"] == native_doc.get("authMethod"), (label, result, native_doc)
        assert result["provider"] == native_doc.get("apiProvider"), (label, result, native_doc)
        assert result["analytics_disabled"] is native_doc.get("analyticsDisabled"), (label, result, native_doc)
        assert result["login_expires_at"] == native_doc.get("loginExpiresAt"), (label, result, native_doc)
        assert result["console_profile_sign_in_offered"] == native_doc.get("consoleProfileSignInOffered"), (
            label,
            result,
            native_doc,
        )
        assert result["redacted"] is True, (label, result)
        assert result["redacted_fields"] == ["configDirectory", "projectsDirectory"], (label, result)

        raw = status_proc.stdout
        for forbidden in (
            str(root),
            str(home),
            str(config),
            "local-dummy-token-secret",
            "email",
            "orgId",
            "orgName",
            "subscriptionType",
        ):
            assert forbidden not in raw, (label, forbidden, raw)

    # 4. Verify help works cleanly and invalid arguments fail closed with empty stdout.
    help_proc = invoke("cli", "auth", "status", "--help")
    assert help_proc.returncode == 0 and "cli auth status" in help_proc.stdout, (
        help_proc.returncode,
        help_proc.stdout,
        help_proc.stderr,
    )
    for bad_args in (("--json",), ("--text",), ("--bogus",), ("extra",)):
        bad = invoke("cli", "auth", "status", *bad_args)
        assert bad.returncode != 0 and not bad.stdout, (bad_args, bad.returncode, bad.stdout, bad.stderr)

    print("Claude read-only cli.auth.status (logged-out isolated fake home, zero traffic, strict redaction) verified.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-cl-auth-") as tmp, ThreadingHTTPServer(
        ("127.0.0.1", 0), TrafficSink
    ) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            run_test(Path(tmp).resolve(), server.server_port)
        finally:
            server.shutdown()
