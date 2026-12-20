"""Focused isolated Claude 2.1.332 verification for read-only cli.auth.status (logged-out fake home only)."""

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
from fixture import harnctl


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

    def invoke(*args, timeout: float = 20.0):
        return subprocess.run(
            [*harnctl, *args],
            cwd=root,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=timeout,
            text=True,
        )

    # 1. Verify capabilities discovery reports cli.auth.status cleanly on 2.1.332.
    caps_proc = invoke("capabilities")
    assert caps_proc.returncode == 0, (caps_proc.returncode, caps_proc.stderr)
    caps = json.loads(caps_proc.stdout)["result"]
    assert caps["version_match"], caps["installed_version"]
    auth_cap = caps["reference"]["cli.auth.status"]
    assert auth_cap["implemented"] is True, auth_cap
    assert auth_cap["verified"] is True, auth_cap
    assert auth_cap["available"] is True, auth_cap
    assert auth_cap["command"] == "cli auth status", auth_cap
    assert auth_cap["implementation"]["id"] == "cli", auth_cap
    assert auth_cap["implementation"]["test"] == "tests/claude_auth.py", auth_cap
    assert auth_cap["implementation"]["scope"] == "logged-out isolated fake home", auth_cap

    # 2. Run read-only auth status in the logged-out isolated fake home.
    TrafficSink.hits.clear()
    status_proc = invoke("cli", "auth", "status")
    assert status_proc.returncode == 0, (status_proc.returncode, status_proc.stderr, status_proc.stdout)
    assert status_proc.stderr == "", status_proc.stderr
    assert TrafficSink.hits == [], f"unexpected network traffic: {TrafficSink.hits}"

    body = json.loads(status_proc.stdout)
    assert body["meta"] == {
        "harness": "claude",
        "capability": "cli.auth.status",
        "implementation": "cli",
        "outcome": "observed",
    }, body
    result = body["result"]
    assert set(result.keys()) == {"logged_in", "provider"}, result
    assert result["logged_in"] is False, result
    assert result["provider"] == "firstParty", result

    # 3. Verify no identifying paths, account fields, or extra native metadata appear in output.
    raw = status_proc.stdout
    for forbidden in (
        str(root),
        str(home),
        str(config),
        "projectsDirectory",
        "configDirectory",
        "authMethod",
        "analyticsDisabled",
        "loginExpiresAt",
        "consoleProfileSignInOffered",
        "email",
        "orgId",
        "orgName",
        "subscriptionType",
    ):
        assert forbidden not in raw, (forbidden, raw)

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
