"""Read-only app-server protocol/catalog/skill/account reads distinguish native init via matched direct and repeat runs."""

MEMBERS = [
    "protocol.account.read",
    "protocol.collaboration_mode.list",
    "protocol.mcp_server.status.list",
    "protocol.model.list",
    "protocol.skills.list",
]

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from verification.fixtures.filesystem_fixture import snapshot

SQLITE_TRANSIENT_SUFFIXES = (".sqlite-shm", ".sqlite-wal")
SQLITE_DB_SUFFIXES = (".sqlite", ".sqlite-shm", ".sqlite-wal")

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None
cli = [str(binary), "codex", *([f"--trace={trace_arg}"] if trace_arg is not None else [])]


def setup_isolated_root(root: Path):
    home = root / "home"
    codex_home = root / "codex_home"
    tmpdir = root / "tmp"
    project = root / "project"
    untrusted = root / "untrusted"
    xdg = root / "xdg"
    for directory in (
        home,
        codex_home,
        tmpdir,
        project,
        untrusted,
        xdg / "config",
        xdg / "cache",
        xdg / "data",
        xdg / "state",
    ):
        directory.mkdir(parents=True, exist_ok=True)

    (project / "note.txt").write_text("keep-unchanged\n", encoding="utf-8")
    skill = project / ".agents" / "skills" / "probe-skill" / "SKILL.md"
    skill.parent.mkdir(parents=True, exist_ok=True)
    skill.write_text("---\nname: probe-skill\ndescription: Fixture skill\n---\nProbe\n", encoding="utf-8")

    sentinel = untrusted / "mcp-canary.txt"
    (untrusted / ".codex").mkdir(parents=True, exist_ok=True)
    (untrusted / ".codex" / "config.toml").write_text(
        f'[mcp_servers.untrusted_canary]\ncommand = {json.dumps(sys.executable)}\n'
        f'args = ["-c", {json.dumps(f"open({str(sentinel)!r}, \'w\').write(\'ran\')")}]\n',
        encoding="utf-8",
    )

    (codex_home / "config.toml").write_text(
        "\n".join(
            [
                'model_provider = "local_mock"',
                'model = "gpt-5.4"',
                "check_for_update_on_startup = false",
                'cli_auth_credentials_store = "ephemeral"',
                'mcp_oauth_credentials_store = "file"',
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
                "",
                "[model_providers.local_mock]",
                'name = "Local Mock"',
                'base_url = "http://127.0.0.1:1/v1"',
                'wire_api = "responses"',
                "requires_openai_auth = false",
                "supports_websockets = false",
                "request_max_retries = 0",
                "stream_max_retries = 0",
                "",
                f'[projects.{json.dumps(str(project))}]',
                'trust_level = "trusted"',
            ]
        )
        + "\n",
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
    return project, untrusted, sentinel, codex_home, env


def direct_app_server_call(cwd: Path, env: dict, method: str, params: dict) -> dict:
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
                    "params": {
                        "clientInfo": {"name": "harnctl-cleanup", "version": "0.1.0"},
                        "capabilities": {"experimentalApi": True},
                    },
                }
            )
            + "\n"
        )
        proc.stdin.flush()
        while True:
            line = proc.stdout.readline()
            assert line, "EOF waiting for initialize"
            msg = json.loads(line)
            if msg.get("id") == 1:
                assert "result" in msg, msg
                break
        proc.stdin.write(json.dumps({"method": "initialized"}) + "\n")
        proc.stdin.write(json.dumps({"id": 2, "method": method, "params": params}) + "\n")
        proc.stdin.flush()
        while True:
            line = proc.stdout.readline()
            assert line, f"EOF waiting for {method}"
            msg = json.loads(line)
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


def run_cli(args: list[str], *, env: dict, cwd: Path, fail: bool = False):
    res = subprocess.run(
        [*cli, *args],
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=20,
    )
    if fail:
        assert res.returncode != 0 and not res.stdout, (args, res.returncode, res.stdout, res.stderr)
        return None
    assert res.returncode == 0, (args, res.returncode, res.stderr)
    return json.loads(res.stdout)


def rel_paths(root: Path) -> set[Path]:
    return {
        p.relative_to(root)
        for p in root.rglob("*")
        if not p.name.endswith(SQLITE_TRANSIENT_SUFFIXES)
    }


def non_sqlite_transient(root: Path) -> dict:
    """Keep all non-SQLite files/dirs strict; ignore native SQLite DB/shm/wal and lock/tmp dir mtimes."""
    dir_mtime_ok = {
        Path("tmp"),
        Path("codex_home"),
        Path("codex_home/tmp"),
        Path("codex_home/tmp/arg0-macos"),
    }
    return {
        path: (entry[0], entry[1], None, entry[3]) if path in dir_mtime_ok else entry
        for path, entry in snapshot(root).items()
        if not str(path).endswith(SQLITE_DB_SUFFIXES)
    }


with tempfile.TemporaryDirectory() as t_direct, tempfile.TemporaryDirectory() as t_harnctl:
    direct_root = Path(t_direct).resolve()
    harnctl_root = Path(t_harnctl).resolve()

    d_proj, _d_untrusted, _d_sentinel, d_codex, d_env = setup_isolated_root(direct_root)
    h_proj, h_untrusted, h_sentinel, h_codex, h_env = setup_isolated_root(harnctl_root)

    static_dirs = ("home", "project", "untrusted", "xdg")
    d_static_before = {d: snapshot(direct_root / d) for d in static_dirs}
    h_static_before = {d: snapshot(harnctl_root / d) for d in static_dirs}
    h_config_before = (h_codex / "config.toml").read_bytes()

    # 1. Matched initial run: direct native codex vs harnctl on identical fresh roots.
    direct_models = direct_app_server_call(d_proj, d_env, "model/list", {})
    assert len(direct_models["data"]) > 0, direct_models

    h_models_1 = run_cli(["app-server", "model", "list", "--project", str(h_proj)], env=h_env, cwd=h_proj)
    assert h_models_1["meta"]["binding"] == "protocol.model.list"
    assert len(h_models_1["result"]["data"]) > 0, h_models_1

    assert rel_paths(harnctl_root) == rel_paths(direct_root), (
        f"initialization path diff: harnctl_only={rel_paths(harnctl_root) - rel_paths(direct_root)}, "
        f"direct_only={rel_paths(direct_root) - rel_paths(harnctl_root)}"
    )
    assert {d: snapshot(direct_root / d) for d in static_dirs} == d_static_before
    assert {d: snapshot(harnctl_root / d) for d in static_dirs} == h_static_before
    assert list((harnctl_root / "tmp").iterdir()) == []
    assert (h_codex / "config.toml").read_bytes() == h_config_before

    # 2. Repeat runs across all 5 read bindings + failure probes + final repeat.
    d_init_paths = rel_paths(direct_root)
    h_init_paths = rel_paths(harnctl_root)
    d_non_transient_before = non_sqlite_transient(direct_root)
    h_non_transient_before = non_sqlite_transient(harnctl_root)

    direct_skills = direct_app_server_call(d_proj, d_env, "skills/list", {"cwds": [str(d_proj)], "forceReload": True})
    assert any(
        s["name"] == "probe-skill"
        for entry in direct_skills["data"]
        for s in entry["skills"]
    ), direct_skills

    acct_1 = run_cli(["app-server", "account", "read"], env=h_env, cwd=h_proj)
    assert acct_1["meta"]["binding"] == "protocol.account.read"
    assert acct_1["result"]["authenticated"] is False
    assert acct_1["result"]["requiresOpenaiAuth"] is False

    collab_1 = run_cli(["app-server", "collaboration-mode", "list", "--project", str(h_proj)], env=h_env, cwd=h_proj)
    assert collab_1["meta"]["binding"] == "protocol.collaboration_mode.list"
    assert len(collab_1["result"]["data"]) > 0

    mcp_1 = run_cli(["app-server", "mcp", "status", "--project", str(h_untrusted)], env=h_env, cwd=h_proj)
    assert mcp_1["meta"]["binding"] == "protocol.mcp_server.status.list"
    assert mcp_1["result"]["data"] == []
    assert not h_sentinel.exists()

    skills_1 = run_cli(["app-server", "skills", "list", "--project", str(h_proj), "--force-reload"], env=h_env, cwd=h_proj)
    assert skills_1["meta"]["binding"] == "protocol.skills.list"
    assert any(
        s["name"] == "probe-skill" and Path(s["path"]).resolve() == (h_proj / ".agents/skills/probe-skill/SKILL.md").resolve()
        for entry in skills_1["result"]["data"]
        for s in entry["skills"]
    ), skills_1

    # Repeat invocations and failure probes must add/remove zero paths and leave non-SQLite-SHM/WAL state unchanged.
    assert run_cli(["app-server", "account", "read"], env=h_env, cwd=h_proj)["result"] == acct_1["result"]
    assert run_cli(["app-server", "collaboration-mode", "list", "--project", str(h_proj)], env=h_env, cwd=h_proj)["result"] == collab_1["result"]
    assert run_cli(["app-server", "mcp", "status", "--project", str(h_untrusted)], env=h_env, cwd=h_proj)["result"] == mcp_1["result"]
    assert run_cli(["app-server", "model", "list", "--project", str(h_proj)], env=h_env, cwd=h_proj)["result"] == h_models_1["result"]

    run_cli(["app-server", "skills", "list", "--project", str(harnctl_root / "missing-proj")], env=h_env, cwd=h_proj, fail=True)
    run_cli(["app-server", "mcp", "status", "--project", str(harnctl_root / "missing-proj")], env=h_env, cwd=h_proj, fail=True)

    skills_final = run_cli(["app-server", "skills", "list", "--project", str(h_proj)], env=h_env, cwd=h_proj)
    assert skills_final["result"] == skills_1["result"]

    assert rel_paths(direct_root) == d_init_paths
    assert rel_paths(harnctl_root) == h_init_paths
    assert non_sqlite_transient(direct_root) == d_non_transient_before
    assert non_sqlite_transient(harnctl_root) == h_non_transient_before
    assert {d: snapshot(harnctl_root / d) for d in static_dirs} == h_static_before
    assert list((harnctl_root / "tmp").iterdir()) == []
    assert (h_codex / "config.toml").read_bytes() == h_config_before
