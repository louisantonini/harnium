"""Scoped Codex instances verification: read-only same-user process discovery with safe metadata and attachability."""

MEMBERS = ['instance.process.list']

import fcntl
import json
import os
from pathlib import Path
import pty
import select
import signal
import subprocess
import sys
import tempfile
import termios
import time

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


def write_codex_config(codex_home: Path, trusted_projects):
    lines = [
        'model_provider = "local_mock"',
        'model = "default-local-model"',
        "check_for_update_on_startup = false",
        "",
        "[analytics]",
        "enabled = false",
        "",
        "[feedback]",
        "enabled = false",
        "",
        "[model_providers.local_mock]",
        'name = "Local Mock"',
        'base_url = "http://127.0.0.1:1/v1"',
        "requires_openai_auth = false",
        "",
    ]
    for proj in trusted_projects:
        lines.extend([f'[projects."{proj}"]', 'trust_level = "trusted"', ""])
    (codex_home / "config.toml").write_text("\n".join(lines))


def wait_for_socket(sock_path: Path, proc: subprocess.Popen, timeout: float = 10.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline and not sock_path.exists():
        if proc.poll() is not None:
            err = proc.stderr.read().decode("utf-8", errors="replace") if proc.stderr else ""
            raise RuntimeError(f"codex daemon exited early: {proc.returncode} {err}")
        time.sleep(0.05)
    assert sock_path.exists(), f"daemon socket did not appear: {sock_path}"


def stop_proc(proc: subprocess.Popen):
    if proc.poll() is not None:
        return
    proc.send_signal(signal.SIGTERM)
    try:
        proc.wait(5)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait()


with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-cxi-") as tmp:
    root = Path(tmp).resolve()
    home = root / "home"
    codex_home_1 = root / "codex_home_1"
    codex_home_2 = root / "codex_home_2"
    codex_home_3 = root / "codex_home_3"
    proj = root / "proj"
    other_proj = root / "other_proj"
    sock_dir = root / "sock"
    tmpdir = root / "tmp"
    for p in (home, codex_home_1, codex_home_2, codex_home_3, proj, other_proj, sock_dir, tmpdir):
        p.mkdir(mode=0o700)

    for ch in (codex_home_1, codex_home_2, codex_home_3):
        write_codex_config(ch, (proj, other_proj))

    env_1 = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        TMPDIR=str(tmpdir),
        CODEX_HOME=str(codex_home_1),
    )
    env_2 = dict(env_1, CODEX_HOME=str(codex_home_2))
    env_3 = dict(env_1, CODEX_HOME=str(codex_home_3))

    trace_file = trace_arg if trace_arg is not None else root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    # 1. Help & capabilities metadata.
    help_res = run_cli(["codex", "--trace", "process", "instance", "list", "--help"], env=env_1, cwd=proj)
    assert help_res.returncode == 0, help_res.stderr
    assert "Usage: process instance list" in help_res.stdout
    assert "--project <DIR>" in help_res.stdout
    assert "--codex-home <DIR>" in help_res.stdout
    assert "--socket <PATH>" in help_res.stdout
    assert not help_res.stderr

    caps_res = run_cli(["codex", "capabilities"], env=env_1, cwd=proj)
    assert caps_res.returncode == 0, caps_res.stderr
    caps = json.loads(caps_res.stdout)["result"]
    inst_cap = caps["reference"]["instance.process.list"]
    assert inst_cap["implemented"] is True, inst_cap
    assert inst_cap["verified"] is True, inst_cap
    assert inst_cap["available"] is True, inst_cap
    assert inst_cap["requires_instance"] is False, inst_cap
    assert inst_cap["command"] == "process instance list", inst_cap
    assert caps["commands"]["process instance list"] == "instance.process.list"

    # 2. Empty discovery returns [] without auto-starting or creating control dirs.
    empty_proj = run_cli(
        ["codex", f"--trace={trace_file}", "process", "instance", "list", "--project", str(proj)],
        env=env_1,
        cwd=proj,
    )
    assert empty_proj.returncode == 0, empty_proj.stderr
    empty_payload = json.loads(empty_proj.stdout)
    assert empty_payload["meta"] == dict(
        harness="codex",
        capability="instance.process.list",
        implementation="local-process",
        outcome="observed",
    )
    assert empty_payload["result"] == {"instances": []}

    empty_home = run_cli(
        ["codex", "process", "instance", "list", "--codex-home", str(codex_home_1)],
        env=env_1,
        cwd=proj,
    )
    assert empty_home.returncode == 0, empty_home.stderr
    assert json.loads(empty_home.stdout)["result"] == {"instances": []}
    assert not (codex_home_1 / "app-server-control").exists()

    missing_sock = sock_dir / "missing.sock"
    empty_sock = run_cli(
        ["codex", "process", "instance", "list", "--socket", str(missing_sock)],
        env=env_1,
        cwd=proj,
    )
    assert empty_sock.returncode == 0, empty_sock.stderr
    assert json.loads(empty_sock.stdout)["result"] == {"instances": []}
    assert not missing_sock.exists() and not missing_sock.is_symlink()

    # 3. Unrelated same-user processes in the same project must never be returned.
    unrelated_proc = subprocess.Popen(
        ["sleep", "30"],
        cwd=proj,
        env=env_1,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        unrel_res = run_cli(
            ["codex", "process", "instance", "list", "--project", str(proj)],
            env=env_1,
            cwd=proj,
        )
        assert unrel_res.returncode == 0, unrel_res.stderr
        assert json.loads(unrel_res.stdout)["result"] == {"instances": []}

        # 4. Launch real isolated Codex instances (no keystrokes sent):
        #    (a) Daemon with default control socket under codex_home_1 in proj (attachable=True)
        control_dir_1 = codex_home_1 / "app-server-control"
        control_dir_1.mkdir(mode=0o700)
        sock_1 = control_dir_1 / "app-server-control.sock"
        daemon_1 = subprocess.Popen(
            ["codex", "app-server", "--listen", "unix://"],
            cwd=proj,
            env=env_1,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            start_new_session=True,
        )

        #    (b) Stdio App Server in proj (attachable=False)
        stdio_proc = subprocess.Popen(
            ["codex", "app-server", "--stdio"],
            cwd=proj,
            env=env_2,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            start_new_session=True,
        )

        #    (c) WebSocket App Server in proj (non-Unix transport -> attachable=False)
        ws_proc = subprocess.Popen(
            [
                "codex",
                "app-server",
                "--listen",
                "ws://127.0.0.1:0",
            ],
            cwd=proj,
            env=env_2,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            start_new_session=True,
        )

        #    (d) Daemon in other_proj (must be excluded by --project proj)
        control_dir_3 = codex_home_3 / "app-server-control"
        control_dir_3.mkdir(mode=0o700)
        sock_3 = control_dir_3 / "app-server-control.sock"
        daemon_other = subprocess.Popen(
            ["codex", "app-server", "--listen", f"unix://{sock_3}"],
            cwd=other_proj,
            env=env_3,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            start_new_session=True,
        )

        #    (e) Interactive Codex CLI TUI in proj via disposable PTY (no keystrokes sent)
        master_fd, slave_fd = pty.openpty()
        tui_proc = None
        try:
            def attach_ctty():
                os.setsid()
                fcntl.ioctl(slave_fd, termios.TIOCSCTTY, 0)

            tui_proc = subprocess.Popen(
                ["codex", "--no-daemon", "--no-alt-screen"],
                cwd=proj,
                env=env_2,
                stdin=slave_fd,
                stdout=slave_fd,
                stderr=slave_fd,
                preexec_fn=attach_ctty,
            )
            os.close(slave_fd)
            slave_fd = -1

            wait_for_socket(sock_1, daemon_1)
            wait_for_socket(sock_3, daemon_other)

            # Give the TUI process a brief moment to initialize without driving it or sending keys.
            tui_deadline = time.monotonic() + 5.0
            tui_buf = bytearray()
            while time.monotonic() < tui_deadline and tui_proc.poll() is None:
                if select.select([master_fd], [], [], 0.1)[0]:
                    try:
                        chunk = os.read(master_fd, 4096)
                    except OSError:
                        break
                    if not chunk:
                        break
                    tui_buf.extend(chunk)
                    if b"OpenAI Codex" in tui_buf:
                        break
            assert tui_proc.poll() is None, f"TUI exited early: {tui_buf!r}"
            assert stdio_proc.poll() is None, "stdio app-server exited early"
            assert ws_proc.poll() is None, "ws app-server exited early"

            # Query by --project proj: must discover all 4 proj Codex instances, and NOT daemon_other or sleep.
            proj_res = run_cli(
                ["codex", f"--trace={trace_file}", "process", "instance", "list", "--project", str(proj)],
                env=env_1,
                cwd=proj,
            )
            assert proj_res.returncode == 0, proj_res.stderr
            assert not proj_res.stderr
            rows = json.loads(proj_res.stdout)["result"]["instances"]
            by_pid = {row["pid"]: row for row in rows}
            assert set(by_pid.keys()) == {
                daemon_1.pid,
                stdio_proc.pid,
                ws_proc.pid,
                tui_proc.pid,
            }, by_pid

            # Safe metadata only: no args/cmdline/env/prompt fields.
            allowed_keys = {
                "pid",
                "kind",
                "project",
                "terminal",
                "codex_home",
                "socket",
                "attachable",
                "attach_reason",
            }
            for row in rows:
                assert set(row.keys()) == allowed_keys, row

            d1 = by_pid[daemon_1.pid]
            assert d1["kind"] == "daemon", d1
            assert Path(d1["project"]).resolve() == proj, d1
            assert d1["terminal"] is None, d1
            assert d1["codex_home"] and Path(d1["codex_home"]).resolve() == codex_home_1, d1
            assert Path(d1["socket"]).resolve() == sock_1.resolve(), d1
            assert d1["attachable"] is True, d1
            assert d1["attach_reason"] == "control_socket_ready", d1

            st = by_pid[stdio_proc.pid]
            assert st["kind"] == "app-server", st
            assert Path(st["project"]).resolve() == proj, st
            assert st["socket"] is None and st["codex_home"] is None, st
            assert st["attachable"] is False and st["attach_reason"] == "no_control_socket", st

            ws = by_pid[ws_proc.pid]
            assert ws["kind"] == "app-server", ws
            assert Path(ws["project"]).resolve() == proj, ws
            assert ws["socket"] is None and ws["codex_home"] is None, ws
            assert ws["attachable"] is False and ws["attach_reason"] == "no_control_socket", ws

            cli = by_pid[tui_proc.pid]
            assert cli["kind"] == "cli", cli
            assert Path(cli["project"]).resolve() == proj, cli
            assert isinstance(cli["terminal"], str) and cli["terminal"].startswith("tty"), cli
            assert cli["socket"] is None and cli["codex_home"] is None, cli
            assert cli["attachable"] is False and cli["attach_reason"] == "no_control_socket", cli

            # Query by --codex-home codex_home_1: discovers only daemon_1.
            home_res = run_cli(
                ["codex", f"--trace={trace_file}", "process", "instance", "list", "--codex-home", str(codex_home_1)],
                env=env_1,
                cwd=other_proj,
            )
            assert home_res.returncode == 0, home_res.stderr
            home_rows = json.loads(home_res.stdout)["result"]["instances"]
            assert len(home_rows) == 1 and home_rows[0]["pid"] == daemon_1.pid, home_rows
            assert home_rows[0]["attachable"] is True, home_rows

            # Intersection: --codex-home codex_home_1 + --project other_proj returns [].
            mismatch_home = run_cli(
                [
                    "codex",
                    "process",
                    "instance",
                    "list",
                    "--codex-home",
                    str(codex_home_1),
                    "--project",
                    str(other_proj),
                ],
                env=env_1,
                cwd=proj,
            )
            assert mismatch_home.returncode == 0, mismatch_home.stderr
            assert json.loads(mismatch_home.stdout)["result"] == {"instances": []}

            # Query by --socket sock_3: discovers only daemon_other in other_proj.
            sock_res = run_cli(
                ["codex", "process", "instance", "list", "--socket", str(sock_3)],
                env=env_1,
                cwd=proj,
            )
            assert sock_res.returncode == 0, sock_res.stderr
            sock_rows = json.loads(sock_res.stdout)["result"]["instances"]
            assert len(sock_rows) == 1 and sock_rows[0]["pid"] == daemon_other.pid, sock_rows
            assert sock_rows[0]["attachable"] is True, sock_rows
            assert Path(sock_rows[0]["project"]).resolve() == other_proj, sock_rows

            # Query by --project other_proj exercises explicit `--listen unix://<PATH>` discovery.
            other_proj_res = run_cli(
                ["codex", "process", "instance", "list", "--project", str(other_proj)],
                env=env_1,
                cwd=proj,
            )
            assert other_proj_res.returncode == 0, other_proj_res.stderr
            other_rows = json.loads(other_proj_res.stdout)["result"]["instances"]
            assert len(other_rows) == 1 and other_rows[0]["pid"] == daemon_other.pid, other_rows
            assert other_rows[0]["attachable"] is True, other_rows
            assert Path(other_rows[0]["socket"]).resolve() == sock_3.resolve(), other_rows

            # Discovered attachable socket works read-only with `session loaded`.
            loaded_res = run_cli(
                ["codex", "app-server", "session", "loaded", "--socket", d1["socket"]],
                env=env_1,
                cwd=proj,
            )
            assert loaded_res.returncode == 0, loaded_res.stderr
            assert json.loads(loaded_res.stdout)["result"]["threads"] == []
        finally:
            if slave_fd >= 0:
                os.close(slave_fd)
            os.close(master_fd)
            if tui_proc is not None:
                stop_proc(tui_proc)
            stop_proc(daemon_1)
            stop_proc(stdio_proc)
            stop_proc(ws_proc)
            stop_proc(daemon_other)
    finally:
        stop_proc(unrelated_proc)

    # 5. Reject invalid selectors and malformed paths.
    regular_file = root / "not_a_socket"
    regular_file.write_text("plain file")
    for bad in (
        ["process", "instance", "list"],
        ["process", "instance", "list", "--codex-home", str(codex_home_1), "--socket", str(sock_1)],
        ["process", "instance", "list", "--project", str(regular_file)],
        ["process", "instance", "list", "--codex-home", str(regular_file)],
        ["process", "instance", "list", "--socket", str(regular_file)],
        ["process", "instance", "list", "--socket", f"unix://{sock_1}"],
    ):
        bad_res = run_cli(["codex", *bad], env=env_1, cwd=proj)
        assert bad_res.returncode != 0 and not bad_res.stdout, (bad, bad_res.returncode, bad_res.stderr)

    trace_lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
    assert (
        dict(
            harness="codex",
            capability="instance.process.list",
            implementation="local-process",
            outcome="observed",
        )
        in trace_lines
    )

# 6. Version gating rejects mismatched Codex CLI revision before scanning.
with tempfile.TemporaryDirectory(prefix="harnctl-cxi-ver-") as tmp:
    work = Path(tmp).resolve()
    fake = work / "codex"
    fake.write_text("#!/bin/sh\necho 'codex-cli 0.178.0'\n")
    fake.chmod(0o700)
    env = dict(PATH=str(work), HOME=str(work), CODEX_HOME=str(work))
    gated = run_cli(
        ["codex", "process", "instance", "list", "--project", str(work)],
        env=env,
        cwd=work,
    )
    assert gated.returncode != 0 and not gated.stdout
    assert "binding unavailable" in gated.stderr or "operation unavailable" in gated.stderr or "unsupported Codex revision" in gated.stderr, gated.stderr

print("Codex isolated instance discovery passed.")
