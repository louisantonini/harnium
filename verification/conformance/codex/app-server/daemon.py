"""Scoped Codex daemon verification: read-only running thread discovery on an owned temporary isolated daemon."""

MEMBERS = ['session.thread.loaded.list']

from verification.fixtures.codex.daemon_fixture import LocalDaemonWs
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time

REVISION = os.environ["HARNCTL_TARGET_REVISION"]

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None


def run_cli(args, *, env, cwd):
    return subprocess.run(
        [binary, *args],
        cwd=cwd,
        env=env,
        timeout=20,
        capture_output=True,
        text=True,
    )


# Verify against an owned temporary isolated Codex local daemon socket.
with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-cxd-") as tmp:
    root = Path(tmp).resolve()
    home = root / "home"
    codex_home = root / "codex_home"
    proj = root / "proj"
    sock_dir = root / "sock"
    tmpdir = root / "tmp"
    for p in (home, codex_home, proj, sock_dir, tmpdir):
        p.mkdir(mode=0o700)

    (codex_home / "config.toml").write_text(
        f"""
model_provider = "local_mock"
model = "default-local-model"
check_for_update_on_startup = false

[analytics]
enabled = false

[feedback]
enabled = false

[model_providers.local_mock]
name = "Local Mock"
base_url = "http://127.0.0.1:1/v1"
requires_openai_auth = false

[projects."{proj}"]
trust_level = "trusted"
"""
    )

    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        TMPDIR=str(tmpdir),
        CODEX_HOME=str(codex_home),
    )

    # Command help exposes explicit --socket, --cursor, and --limit options.
    help_res = run_cli(["codex", "--trace", "app-server", "session", "loaded", "--help"], env=env, cwd=proj)
    assert help_res.returncode == 0, help_res.stderr
    assert "Usage: harnctl codex app-server session loaded" in help_res.stdout
    assert "--socket <PATH>" in help_res.stdout
    assert "--cursor <CURSOR>" in help_res.stdout
    assert "--limit <LIMIT>" in help_res.stdout
    assert not help_res.stderr

    # Capabilities report advertises session.thread.loaded.list as instance-scoped (available=null without socket).
    caps_res = run_cli(["codex", "bindings"], env=env, cwd=proj)
    assert caps_res.returncode == 0, caps_res.stderr
    caps = json.loads(caps_res.stdout)["result"]
    loaded_cap = caps["interfaces"]["app-server"]["session.thread.loaded.list"]
    assert loaded_cap["implemented"] is True
    assert loaded_cap["available"] is None
    assert loaded_cap["requires_instance"] is True
    assert loaded_cap["command"] == "app-server session loaded"
    assert caps["commands"]["app-server session loaded"] == "session.thread.loaded.list"

    # Non-existent socket must fail cleanly and NEVER auto-start a daemon.
    missing_sock = sock_dir / "missing.sock"
    missing_res = run_cli(
        ["codex", "app-server", "session", "loaded", "--socket", str(missing_sock)],
        env=env,
        cwd=proj,
    )
    assert missing_res.returncode != 0 and not missing_res.stdout
    assert not missing_sock.exists() and not missing_sock.is_symlink()

    control_dir = codex_home / "app-server-control"
    by_home = ["codex", "app-server", "session", "loaded", "--codex-home", str(codex_home)]
    assert run_cli(by_home, env=env, cwd=proj).returncode != 0
    assert not control_dir.exists()
    control_dir.mkdir(mode=0o700)
    sock_path = control_dir / "app-server-control.sock"
    daemon_proc = subprocess.Popen(
        ["codex", "app-server", "--listen", f"unix://{sock_path}"],
        cwd=proj,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )
    trace_file = trace_arg if trace_arg is not None else root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    try:
        deadline = time.monotonic() + 10.0
        while time.monotonic() < deadline and not sock_path.exists():
            if daemon_proc.poll() is not None:
                err = daemon_proc.stderr.read().decode("utf-8", errors="replace")
                raise RuntimeError(f"isolated daemon exited early: {daemon_proc.returncode} {err}")
            time.sleep(0.05)
        assert sock_path.exists(), "isolated daemon socket did not appear"

        # 1a. Empty loaded thread list on fresh isolated daemon.
        empty_res = run_cli(
            ["codex", f"--trace={trace_file}", "app-server", "session", "loaded", "--socket", str(sock_path)],
            env=env,
            cwd=proj,
        )
        assert empty_res.returncode == 0, empty_res.stderr
        assert not empty_res.stderr
        empty_payload = json.loads(empty_res.stdout)
        assert empty_payload["meta"] == dict(
            harness="codex",
            namespace="app-server", binding="session.thread.loaded.list",
            implementation="daemon",
            outcome="observed",
        )
        assert empty_payload["result"]["threads"] == []
        assert empty_payload["result"]["next_cursor"] is None
        assert empty_payload["result"]["daemon"]["version"] == REVISION
        assert Path(empty_payload["result"]["daemon"]["codex_home"]).resolve() == codex_home

        discovered = run_cli(by_home, env=env, cwd=proj)
        assert discovered.returncode == 0, discovered.stderr
        assert json.loads(discovered.stdout)["result"] == empty_payload["result"]
        assert run_cli([*by_home, "--socket", str(sock_path)], env=env, cwd=proj).returncode != 0
        # 1b. Seed two ephemeral threads on our isolated daemon and discover them read-only.
        seeder = LocalDaemonWs(sock_path)
        try:
            t1 = seeder.call("thread/start", {"cwd": str(proj), "ephemeral": True})["thread"]["id"]
            t2 = seeder.call("thread/start", {"cwd": str(proj), "ephemeral": True})["thread"]["id"]
            expected_ids = sorted([t1, t2])

            full_res = run_cli(
                ["codex", f"--trace={trace_file}", "app-server", "session", "loaded", "--socket", str(sock_path)],
                env=env,
                cwd=proj,
            )
            assert full_res.returncode == 0, full_res.stderr
            full_payload = json.loads(full_res.stdout)
            assert full_payload["result"]["threads"] == expected_ids
            assert full_payload["result"]["next_cursor"] is None

            # 1c. Verify cursor/limit pagination.
            page1_res = run_cli(
                ["codex", "app-server", "session", "loaded", "--socket", str(sock_path), "--limit", "1"],
                env=env,
                cwd=proj,
            )
            assert page1_res.returncode == 0, page1_res.stderr
            page1 = json.loads(page1_res.stdout)["result"]
            assert page1["threads"] == [expected_ids[0]]
            assert page1["next_cursor"] == expected_ids[0]

            page2_res = run_cli(
                [
                    "codex",
                    "app-server",
                    "session",
                    "loaded",
                    "--socket",
                    str(sock_path),
                    "--limit",
                    "1",
                    "--cursor",
                    page1["next_cursor"],
                ],
                env=env,
                cwd=proj,
            )
            assert page2_res.returncode == 0, page2_res.stderr
            page2 = json.loads(page2_res.stdout)["result"]
            assert page2["threads"] == [expected_ids[1]]
            assert page2["next_cursor"] is None
        finally:
            seeder.close()

        # 1d. Reject invalid inputs before connecting.
        regular_file = root / "not_a_socket"
        regular_file.write_text("plain file")
        for bad in (
            ["app-server", "session", "loaded"],
            ["app-server", "session", "loaded", "--socket", str(regular_file)],
            ["app-server", "session", "loaded", "--socket", f"unix://{sock_path}"],
            ["app-server", "session", "loaded", "--socket", str(sock_path), "--limit", "0"],
            ["app-server", "session", "loaded", "--socket", str(sock_path), "--limit", "abc"],
            ["app-server", "session", "loaded", "--socket", str(sock_path), "--cursor", ""],
        ):
            bad_res = run_cli(["codex", *bad], env=env, cwd=proj)
            assert bad_res.returncode != 0 and not bad_res.stdout, (bad, bad_res.returncode, bad_res.stderr)

        # Verify trace receipt recorded the observed daemon binding.
        trace_lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
        assert (
            dict(
                harness="codex",
                namespace="app-server", binding="session.thread.loaded.list",
                implementation="daemon",
                outcome="observed",
            )
            in trace_lines
        )
    finally:
        daemon_proc.send_signal(signal.SIGTERM)
        try:
            daemon_proc.wait(5)
        except subprocess.TimeoutExpired:
            daemon_proc.kill()
            daemon_proc.wait()

    # After daemon shutdown, targeting the same socket path must fail and NOT auto-start.
    stopped_res = run_cli(
        ["codex", "app-server", "session", "loaded", "--socket", str(sock_path)],
        env=env,
        cwd=proj,
    )
    assert stopped_res.returncode != 0 and not stopped_res.stdout
    assert not sock_path.exists() and not sock_path.is_symlink()
