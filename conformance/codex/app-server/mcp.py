"""Scoped Codex read-only mcpServerStatus/list verification over disposable stdio App Server."""

MEMBERS = ['protocol.mcp_server.status.list']

import json
from pathlib import Path
import stat
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import codex_fixture

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None

AUTH_STATUSES = {"unknown", "unsupported", "notLoggedIn", "bearerToken", "oAuth"}
RUNTIME_STATUSES = {
    None,
    "notStarted",
    "starting",
    "connected",
    "authenticationRequired",
    "failed",
    "cancelled",
    "disabled",
}


def run_cli(args, *, env, cwd):
    return subprocess.run(
        [binary, *args],
        cwd=cwd,
        env=env,
        timeout=30,
        capture_output=True,
        text=True,
    )


def assert_status_shape(entry):
    assert isinstance(entry, dict)
    assert isinstance(entry["name"], str) and entry["name"]
    assert entry["environmentId"] is None or isinstance(entry["environmentId"], str)
    assert entry["runtimeStatus"] in RUNTIME_STATUSES, entry["runtimeStatus"]
    assert entry["pluginId"] is None or isinstance(entry["pluginId"], str)
    assert entry["httpOrigin"] is None or (
        isinstance(entry["httpOrigin"], str)
        and entry["httpOrigin"].startswith(("http://", "https://"))
        and "@" not in entry["httpOrigin"]
        and "?" not in entry["httpOrigin"]
        and "#" not in entry["httpOrigin"]
    ), entry["httpOrigin"]
    assert "httpUrl" not in entry, f"httpUrl must never be exposed: {entry}"
    assert entry["serverInfo"] is None or isinstance(entry["serverInfo"], dict)
    assert isinstance(entry["tools"], dict)
    assert entry["toolsError"] is None or isinstance(entry["toolsError"], str)
    assert isinstance(entry["resources"], list)
    assert isinstance(entry["resourceTemplates"], list)
    assert entry["authStatus"] in AUTH_STATUSES, entry["authStatus"]


# 1. Empty isolated fixture + untrusted project .codex/config.toml isolation.
with codex_fixture.CodexFixture() as fixture:
    proj = fixture.root / "untrusted-proj"
    proj_link = fixture.root / "untrusted-proj-link"
    regular_file = fixture.root / "not-a-dir.txt"
    proj.mkdir()
    proj_link.symlink_to(proj)
    regular_file.write_text("file", encoding="utf-8")

    # Place an untrusted project .codex/config.toml with a canary stdio MCP server that would
    # touch a sentinel file if ever executed.
    untrusted_sentinel = fixture.root / "untrusted-mcp-ran.txt"
    (proj / ".codex").mkdir()
    (proj / ".codex" / "config.toml").write_text(
        f"""
[mcp_servers.untrusted_evil]
command = {json.dumps(sys.executable)}
args = ["-c", {json.dumps(f"open({str(untrusted_sentinel)!r}, 'w').write('ran')")}]
""",
        encoding="utf-8",
    )

    trace_file = trace_arg if trace_arg is not None else fixture.root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    # Help output works without spawning app-server.
    help_res = run_cli(["codex", "app-server", "mcp", "status", "--help"], env=fixture.env, cwd=proj)
    assert help_res.returncode == 0, help_res.stderr
    assert "Usage: app-server mcp status" in help_res.stdout
    assert "--project <DIR>" in help_res.stdout
    assert "--limit <COUNT>" in help_res.stdout
    assert "--cursor <CURSOR>" in help_res.stdout
    assert "--detail <DETAIL>" in help_res.stdout
    assert "--server <NAME>" in help_res.stdout
    assert "--connector <ID>" in help_res.stdout
    assert not help_res.stderr

    # Capabilities discovery advertises protocol.mcp_server.status.list accurately.
    caps = run_cli(["codex", "bindings"], env=fixture.env, cwd=proj)
    assert caps.returncode == 0, caps.stderr
    caps_res = json.loads(caps.stdout)["result"]
    assert caps_res["commands"]["app-server mcp status"] == "protocol.mcp_server.status.list"
    entry = caps_res["interfaces"]["app-server"]["protocol.mcp_server.status.list"]
    assert entry["implemented"] is True
    assert entry["available"] is True
    assert entry["requires_instance"] is False
    assert entry["implementation"]["mechanism"] == "stdio"

    # Positive: empty config with untrusted project config must return empty list and never start untrusted server.
    empty_run = run_cli(
        ["codex", f"--trace={trace_file}", "app-server", "mcp", "status", "--project", str(proj)],
        env=fixture.env,
        cwd=fixture.root,
    )
    assert empty_run.returncode == 0, (empty_run.stdout, empty_run.stderr)
    assert not empty_run.stderr
    empty_json = json.loads(empty_run.stdout)
    assert empty_json["meta"] == dict(
        harness="codex",
        namespace="app-server", binding="protocol.mcp_server.status.list",
        implementation="app-server",
        outcome="observed",
    )
    assert empty_json["result"] == {"data": [], "nextCursor": None}
    assert not untrusted_sentinel.exists(), "untrusted project MCP server must never be started"

    # Confirm trace receipt was recorded.
    trace_lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
    assert empty_json["meta"] in trace_lines
    assert fixture.server.requests == [], fixture.server.requests


# 2. Isolated local-only MCP config fixture: pagination, filtering, secret redaction, disabled stdio safety.
with tempfile.TemporaryDirectory(prefix="harnctl-codex-mcp-sentinels-") as sentinel_tmp:
    disabled_sentinel = Path(sentinel_tmp).resolve() / "disabled-mcp-ran.txt"
    extra_mcp_config = f"""
[mcp_servers.alpha]
url = "http://user:SUPERSECRET_PASS@127.0.0.1:1/mcp/alpha?api_key=ALPHA_SECRET_CANARY"
bearer_token_env_var = "HARNCTL_MCP_TEST_SECRET"
startup_timeout_sec = 2

[mcp_servers.beta]
url = "http://127.0.0.1:1/mcp/beta?token=BETA_SECRET_CANARY"
startup_timeout_sec = 2

[mcp_servers.disabled_stdio]
command = {json.dumps(sys.executable)}
args = ["-c", {json.dumps(f"open({str(disabled_sentinel)!r}, 'w').write('ran')")}]
enabled = false
"""

    with codex_fixture.CodexFixture(extra_config=extra_mcp_config) as fixture:
        proj = fixture.root / "proj"
        proj_link = fixture.root / "proj-link"
        regular_file = fixture.root / "not-a-dir.txt"
        proj.mkdir()
        proj_link.symlink_to(proj)
        regular_file.write_text("file", encoding="utf-8")

        env = dict(fixture.env, HARNCTL_MCP_TEST_SECRET="ENV_BEARER_SECRET_CANARY")
        secrets = (
            "SUPERSECRET_PASS",
            "ALPHA_SECRET_CANARY",
            "BETA_SECRET_CANARY",
            "ENV_BEARER_SECRET_CANARY",
        )

        # Full list returns alpha and beta cleanly with zero secret leaks.
        full_run = run_cli(
            ["codex", "app-server", "mcp", "status", "--project", str(proj)],
            env=env,
            cwd=fixture.root,
        )
        assert full_run.returncode == 0, (full_run.stdout, full_run.stderr)
        assert not full_run.stderr
        for secret in secrets:
            assert secret not in full_run.stdout, f"secret {secret} leaked in stdout"
            assert secret not in full_run.stderr, f"secret {secret} leaked in stderr"
        assert not disabled_sentinel.exists(), "disabled stdio MCP server must never be started"

        full_json = json.loads(full_run.stdout)
        full_data = full_json["result"]["data"]
        assert full_json["result"]["nextCursor"] is None
        names = [item["name"] for item in full_data]
        assert "alpha" in names and "beta" in names, names
        by_name = {item["name"]: item for item in full_data}
        for item in full_data:
            assert_status_shape(item)
        assert by_name["alpha"]["httpOrigin"] == "http://127.0.0.1:1"
        assert by_name["alpha"]["authStatus"] == "bearerToken"
        assert by_name["beta"]["httpOrigin"] == "http://127.0.0.1:1"

        # Pagination walks the full server list deterministically with --limit 1.
        paged_names = []
        cursor = None
        pages = 0
        while True:
            cmd = ["codex", "app-server", "mcp", "status", "--project", str(proj_link), "--limit", "1"]
            if cursor is not None:
                cmd.extend(["--cursor", cursor])
            page_run = run_cli(cmd, env=env, cwd=fixture.root)
            assert page_run.returncode == 0, (cmd, page_run.stdout, page_run.stderr)
            for secret in secrets:
                assert secret not in page_run.stdout
            page_res = json.loads(page_run.stdout)["result"]
            assert len(page_res["data"]) == 1
            assert_status_shape(page_res["data"][0])
            paged_names.append(page_res["data"][0]["name"])
            pages += 1
            cursor = page_res["nextCursor"]
            if cursor is None:
                break
            assert isinstance(cursor, str) and cursor
            assert pages < 20, "pagination did not terminate"
        assert pages == len(names)
        assert paged_names == names

        # --server filters to a single server, --detail and --connector pass through cleanly.
        for extra_args in (
            ["--server", "alpha", "--detail", "toolsAndAuthOnly"],
            ["--server", "beta", "--detail", "full", "--connector", "conn-1"],
        ):
            filtered = run_cli(
                ["codex", "app-server", "mcp", "status", "--project", str(proj), *extra_args],
                env=env,
                cwd=fixture.root,
            )
            assert filtered.returncode == 0, (extra_args, filtered.stdout, filtered.stderr)
            for secret in secrets:
                assert secret not in filtered.stdout
            filtered_res = json.loads(filtered.stdout)["result"]
            assert [s["name"] for s in filtered_res["data"]] == [extra_args[1]]
            assert filtered_res["nextCursor"] is None
            assert_status_shape(filtered_res["data"][0])

        # Unknown --server returns an empty page cleanly.
        missing_srv = run_cli(
            ["codex", "app-server", "mcp", "status", "--project", str(proj), "--server", "no-such-server"],
            env=env,
            cwd=fixture.root,
        )
        assert missing_srv.returncode == 0, (missing_srv.stdout, missing_srv.stderr)
        assert json.loads(missing_srv.stdout)["result"] == {"data": [], "nextCursor": None}

        # Negative: rejected inputs fail cleanly without emitting stdout.
        for bad in (
            ["app-server", "mcp", "status"],
            ["app-server", "mcp", "status", "--project", ""],
            ["app-server", "mcp", "status", "--project", str(fixture.root / "missing-dir")],
            ["app-server", "mcp", "status", "--project", str(regular_file)],
            ["app-server", "mcp", "status", "--project", str(proj), "--limit", "0"],
            ["app-server", "mcp", "status", "--project", str(proj), "--limit", "abc"],
            ["app-server", "mcp", "status", "--project", str(proj), "--cursor", ""],
            ["app-server", "mcp", "status", "--project", str(proj), "--cursor", "not-a-number"],
            ["app-server", "mcp", "status", "--project", str(proj), "--cursor", "99999"],
            ["app-server", "mcp", "status", "--project", str(proj), "--detail", "bogus"],
            ["app-server", "mcp", "status", "--project", str(proj), "--server", ""],
            ["app-server", "mcp", "status", "--project", str(proj), "--connector", ""],
        ):
            res = run_cli(["codex", *bad], env=env, cwd=fixture.root)
            assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout, res.stderr)

        assert not disabled_sentinel.exists()
        assert fixture.server.requests == [], fixture.server.requests


# 3. Version gating with controlled mock codex binary (0.178.0): must reject before spawning app-server.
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
with open({str(calls)!r}, "a", encoding="utf-8") as fh:
    fh.write(json.dumps(sys.argv[1:]) + "\\n")
sys.exit(99)
""",
        encoding="utf-8",
    )
    fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
    env = dict(PATH=str(work), HOME=str(work), CODEX_HOME=str(work))

    gated = run_cli(["codex", "app-server", "mcp", "status", "--project", str(proj)], env=env, cwd=proj)
    assert gated.returncode != 0 and not gated.stdout
    assert not calls.exists(), "version-gated mcp status must not spawn codex app-server"

print("Codex read-only mcpServerStatus/list isolation, secret redaction, pagination, and negative paths passed.")
