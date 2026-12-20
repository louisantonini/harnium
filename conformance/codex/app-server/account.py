"""Scoped Codex read-only account/read verification over disposable stdio App Server."""

MEMBERS = ['protocol.account.read']

import base64
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading

REVISION = os.environ["HARNCTL_TARGET_REVISION"]

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None

ALLOWED_KEYS = {
    "authenticated",
    "authType",
    "planType",
    "requiresOpenaiAuth",
    "usesCodexManagedCredentials",
}

FORBIDDEN_KEYS = {
    "email",
    "userId",
    "user_id",
    "workspaceName",
    "workspace_name",
    "workspaceRouting",
    "workspace_routing",
    "chatgptAccountId",
    "backendOrigin",
    "token",
    "accessToken",
    "access_token",
    "refreshToken",
    "refresh_token",
    "idToken",
    "id_token",
    "apiKey",
    "api_key",
}


class NoTrafficSpy:
    """Local loopback HTTP spy confirming zero network calls occur during account/read."""

    def __init__(self):
        self.requests = []
        outer = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                outer.requests.append(("GET", self.path))
                self.send_response(500)
                self.end_headers()

            def do_POST(self):
                outer.requests.append(("POST", self.path))
                self.send_response(500)
                self.end_headers()

            def log_message(self, format, *args):
                pass

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self._server.server_address[1]
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    @property
    def base_url(self):
        return f"http://127.0.0.1:{self.port}/v1"

    @property
    def chatgpt_base_url(self):
        return f"http://127.0.0.1:{self.port}/backend-api/"

    def close(self):
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(timeout=2)

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()


def run_cli(args, *, env, cwd):
    return subprocess.run(
        [binary, *args],
        cwd=cwd,
        env=env,
        timeout=30,
        capture_output=True,
        text=True,
    )


def make_fake_jwt(payload):
    def b64(obj):
        raw = json.dumps(obj, separators=(",", ":")).encode("utf-8")
        return base64.urlsafe_b64encode(raw).decode("ascii").rstrip("=")

    header = {"alg": "none", "typ": "JWT"}
    return f"{b64(header)}.{b64(payload)}.fake-sig"


def assert_sanitized(res, *, expected, forbidden_substrings=()):
    assert res.returncode == 0, (res.returncode, res.stderr)
    parsed = json.loads(res.stdout)
    assert parsed["meta"] == dict(
        harness="codex",
        namespace="app-server", binding="protocol.account.read",
        implementation="app-server",
        outcome="observed",
    )
    result = parsed["result"]
    assert set(result.keys()) == ALLOWED_KEYS, result
    assert not (set(result.keys()) & FORBIDDEN_KEYS), result
    assert result == expected, (result, expected)
    def iter_keys(node):
        if isinstance(node, dict):
            for k, v in node.items():
                yield k
                yield from iter_keys(v)
        elif isinstance(node, list):
            for item in node:
                yield from iter_keys(item)

    all_keys = set(iter_keys(parsed))
    assert not (all_keys & FORBIDDEN_KEYS), f"forbidden keys {all_keys & FORBIDDEN_KEYS} in {parsed}"
    combined = res.stdout + "\n" + res.stderr
    for secret in forbidden_substrings:
        assert secret not in combined, f"leaked sentinel {secret!r}"
    return parsed


def write_isolated_config(codex_home, *, spy, requires_openai_auth):
    (codex_home / "config.toml").write_text(
        f"""
model_provider = "local_account_test"
model = "gpt-5.4"
cli_auth_credentials_store = "file"
chatgpt_base_url = "{spy.chatgpt_base_url}"
check_for_update_on_startup = false

[analytics]
enabled = false

[feedback]
enabled = false

[model_providers.local_account_test]
name = "Local Account Test"
base_url = "{spy.base_url}"
wire_api = "responses"
requires_openai_auth = {"true" if requires_openai_auth else "false"}
supports_websockets = false
request_max_retries = 0
stream_max_retries = 0
""",
        encoding="utf-8",
    )


# 1. Real Codex account/read in disposable isolated CODEX_HOME with zero network traffic.
with NoTrafficSpy() as spy, tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp).resolve()
    home = root / "home"
    codex_home = root / "codex_home"
    proj = root / "proj"
    tmpdir = root / "tmp"
    for p in (home, codex_home, proj, tmpdir):
        p.mkdir()

    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        TMPDIR=str(tmpdir),
        CODEX_HOME=str(codex_home),
    )

    trace_file = trace_arg if trace_arg is not None else root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    # Help output works without spawning app-server.
    help_res = run_cli(["codex", "app-server", "account", "read", "--help"], env=env, cwd=proj)
    assert help_res.returncode == 0, help_res.stderr
    assert "Usage: app-server account read" in help_res.stdout
    assert "--refresh-token" not in help_res.stdout
    assert not help_res.stderr

    # Capabilities discovery advertises protocol.account.read accurately.
    write_isolated_config(codex_home, spy=spy, requires_openai_auth=False)
    caps = run_cli(["codex", "bindings"], env=env, cwd=proj)
    assert caps.returncode == 0, caps.stderr
    caps_res = json.loads(caps.stdout)["result"]
    assert caps_res["commands"]["app-server account read"] == "protocol.account.read"
    entry = caps_res["interfaces"]["app-server"]["protocol.account.read"]
    assert entry["implemented"] is True
    assert entry["available"] is True
    assert entry["requires_instance"] is False
    assert entry["implementation"]["mechanism"] == "stdio"

    # Case A: Signed-out local provider (requires_openai_auth = false) with trace receipt.
    res_local = run_cli(
        ["codex", f"--trace={trace_file}", "app-server", "account", "read"],
        env=env,
        cwd=proj,
    )
    parsed_local = assert_sanitized(
        res_local,
        expected={
            "authenticated": False,
            "authType": None,
            "planType": None,
            "requiresOpenaiAuth": False,
            "usesCodexManagedCredentials": None,
        },
    )

    # Case B: Signed-out OpenAI-auth provider (requires_openai_auth = true, no credentials).
    write_isolated_config(codex_home, spy=spy, requires_openai_auth=True)
    res_unauth = run_cli(["codex", "app-server", "account", "read"], env=env, cwd=proj)
    assert_sanitized(
        res_unauth,
        expected={
            "authenticated": False,
            "authType": None,
            "planType": None,
            "requiresOpenaiAuth": True,
            "usesCodexManagedCredentials": None,
        },
    )

    # Case C: Fake API key stored in isolated CODEX_HOME/auth.json.
    fake_api_key = "sk-fake-sentinel-secret-key-9999"
    (codex_home / "auth.json").write_text(
        json.dumps({"auth_mode": "apikey", "OPENAI_API_KEY": fake_api_key}),
        encoding="utf-8",
    )
    res_apikey = run_cli(["codex", "app-server", "account", "read"], env=env, cwd=proj)
    assert_sanitized(
        res_apikey,
        expected={
            "authenticated": True,
            "authType": "apiKey",
            "planType": None,
            "requiresOpenaiAuth": True,
            "usesCodexManagedCredentials": None,
        },
        forbidden_substrings=(fake_api_key,),
    )

    # Case D: Fake offline ChatGPT auth.json with sentinel email, user ID, and tokens (no account_id).
    fake_email = "secret-person@example.invalid"
    fake_user_id = "user-secret-sentinel-id-42"
    fake_access_token = "fake-access-token-sentinel-1111"
    fake_refresh_token = "fake-refresh-token-sentinel-2222"
    fake_id_token = make_fake_jwt(
        {
            "email": fake_email,
            "https://api.openai.com/auth": {
                "chatgpt_plan_type": "plus",
                "chatgpt_user_id": fake_user_id,
            },
        }
    )
    (codex_home / "auth.json").write_text(
        json.dumps(
            {
                "auth_mode": "chatgpt",
                "OPENAI_API_KEY": None,
                "tokens": {
                    "id_token": fake_id_token,
                    "access_token": fake_access_token,
                    "refresh_token": fake_refresh_token,
                    "account_id": None,
                },
                "last_refresh": "2026-01-01T00:00:00Z",
            }
        ),
        encoding="utf-8",
    )
    res_chatgpt = run_cli(["codex", "app-server", "account", "read"], env=env, cwd=proj)
    assert_sanitized(
        res_chatgpt,
        expected={
            "authenticated": True,
            "authType": "chatgpt",
            "planType": "plus",
            "requiresOpenaiAuth": True,
            "usesCodexManagedCredentials": None,
        },
        forbidden_substrings=(
            fake_email,
            fake_user_id,
            fake_access_token,
            fake_refresh_token,
            fake_id_token,
        ),
    )

    # Case E: Negative CLI args rejected before spawning app-server.
    for bad in (
        ["app-server", "account", "read", "--refresh-token"],
        ["app-server", "account", "read", "--unknown-flag"],
        ["app-server", "account", "read", "unexpected-positional"],
    ):
        bad_res = run_cli(["codex", *bad], env=env, cwd=proj)
        assert bad_res.returncode != 0 and not bad_res.stdout, (bad, bad_res.returncode, bad_res.stdout)

    # Confirm no token-refresh, OAuth, or account-routing endpoints were hit on the local spy.
    for method, path in spy.requests:
        lower = path.lower()
        assert not any(k in lower for k in ("oauth", "token", "account", "login", "auth")), (
            method,
            path,
        )

    # Confirm trace file contains observed receipt for protocol.account.read.
    lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
    assert parsed_local["meta"] in lines


# 2. Controlled mock codex app-server verifying refreshToken=false and strict sanitisation.
with tempfile.TemporaryDirectory() as tmp:
    work = Path(tmp).resolve()
    proj = work / "proj"
    proj.mkdir()
    wire_log = work / "wire.jsonl"
    mode_file = work / "mode.txt"
    fake = work / "codex"
    fake.write_text(
        f"""#!{sys.executable}
import json, pathlib, sys
if sys.argv[1:] == ["--version"]:
    print("codex-cli {REVISION}")
    sys.exit(0)
if sys.argv[1:] != ["app-server", "--listen", "stdio://"]:
    sys.exit(98)
mode = pathlib.Path({str(mode_file)!r}).read_text().strip()
for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({{
            "id": msg["id"],
            "result": {{
                "userAgent": "codex/{REVISION}",
                "codexHome": {str(work)!r},
                "platformFamily": "unix",
                "platformOs": "macos"
            }}
        }}), flush=True)
    elif method == "initialized":
        continue
    elif method == "account/read":
        with open({str(wire_log)!r}, "a") as fh:
            fh.write(json.dumps({{"method": method, "params": msg.get("params")}}) + "\\n")
        if mode == "chatgpt_sensitive":
            result = {{
                "account": {{
                    "type": "chatgpt",
                    "email": "wire-secret@example.invalid",
                    "planType": "enterprise",
                    "workspaceName": "Top Secret Workspace",
                    "accessToken": "tok-wire-secret"
                }},
                "userId": "user-wire-secret",
                "requiresOpenaiAuth": True,
                "workspaceRouting": {{
                    "chatgptAccountId": "acct-wire-secret",
                    "backendOrigin": "https://wire-secret.example.invalid",
                    "accountRoutingOverride": "us"
                }}
            }}
            print(json.dumps({{"id": msg["id"], "result": result}}), flush=True)
        elif mode == "bedrock":
            print(json.dumps({{
                "id": msg["id"],
                "result": {{
                    "account": {{"type": "amazonBedrock", "usesCodexManagedCredentials": True}},
                    "userId": None,
                    "requiresOpenaiAuth": False,
                    "workspaceRouting": None
                }}
            }}), flush=True)
        elif mode == "gcp":
            print(json.dumps({{
                "id": msg["id"],
                "result": {{
                    "account": {{"type": "gcp"}},
                    "userId": None,
                    "requiresOpenaiAuth": False,
                    "workspaceRouting": None
                }}
            }}), flush=True)
        elif mode == "malformed":
            print(json.dumps({{
                "id": msg["id"],
                "result": {{
                    "account": {{"type": "chatgpt", "planType": "leaked-email@example.invalid"}},
                    "userId": None,
                    "requiresOpenaiAuth": True,
                    "workspaceRouting": None
                }}
            }}), flush=True)
        elif mode == "rpc_error":
            print(json.dumps({{
                "id": msg["id"],
                "error": {{"code": -32603, "message": "mock account error"}}
            }}), flush=True)
"""
    )
    fake.chmod(0o700)
    env = dict(PATH=str(work), HOME=str(work), CODEX_HOME=str(work))

    mode_file.write_text("chatgpt_sensitive")
    res = run_cli(["codex", "app-server", "account", "read"], env=env, cwd=proj)
    assert_sanitized(
        res,
        expected={
            "authenticated": True,
            "authType": "chatgpt",
            "planType": "enterprise",
            "requiresOpenaiAuth": True,
            "usesCodexManagedCredentials": None,
        },
        forbidden_substrings=(
            "wire-secret@example.invalid",
            "Top Secret Workspace",
            "tok-wire-secret",
            "user-wire-secret",
            "acct-wire-secret",
            "wire-secret.example.invalid",
        ),
    )

    mode_file.write_text("bedrock")
    res_bedrock = run_cli(["codex", "app-server", "account", "read"], env=env, cwd=proj)
    assert_sanitized(
        res_bedrock,
        expected={
            "authenticated": True,
            "authType": "amazonBedrock",
            "planType": None,
            "requiresOpenaiAuth": False,
            "usesCodexManagedCredentials": True,
        },
    )

    mode_file.write_text("gcp")
    res_gcp = run_cli(["codex", "app-server", "account", "read"], env=env, cwd=proj)
    assert_sanitized(
        res_gcp,
        expected={
            "authenticated": True,
            "authType": "gcp",
            "planType": None,
            "requiresOpenaiAuth": False,
            "usesCodexManagedCredentials": None,
        },
    )

    mode_file.write_text("malformed")
    res_bad = run_cli(["codex", "app-server", "account", "read"], env=env, cwd=proj)
    assert res_bad.returncode != 0 and not res_bad.stdout

    mode_file.write_text("rpc_error")
    res_err = run_cli(["codex", "app-server", "account", "read"], env=env, cwd=proj)
    assert res_err.returncode != 0 and not res_err.stdout and "mock account error" in res_err.stderr

    # Verify every wire request sent refreshToken=False explicitly.
    wire_calls = [json.loads(line) for line in wire_log.read_text().splitlines() if line.strip()]
    assert len(wire_calls) == 5, wire_calls
    assert all(call == {"method": "account/read", "params": {"refreshToken": False}} for call in wire_calls), wire_calls


# 3. Version gating with a controlled mock codex binary (0.178.0): must reject before spawning app-server.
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

    gated = run_cli(["codex", "app-server", "account", "read"], env=env, cwd=proj)
    assert gated.returncode != 0 and not gated.stdout
    assert not calls.exists(), "version-gated account read must not spawn codex app-server"

print("Codex read-only sanitised account/read (refreshToken=false), wire check, and negative paths passed.")
