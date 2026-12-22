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
import threading
import time

from verification.fixtures.codex.codex_fixture import CodexFixture, text_response
from verification.fixtures.codex.daemon_fixture import LocalDaemonWs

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


def write_codex_config(codex_home: Path, trusted_projects, *, base_url="http://127.0.0.1:1/v1"):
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
        f'base_url = "{base_url}"',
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

    # 1. Help & bindings metadata.
    help_res = run_cli(["codex", "--trace", "process", "instance", "list", "--help"], env=env_1, cwd=proj)
    assert help_res.returncode == 0, help_res.stderr
    assert "Usage: harnctl codex process instance list" in help_res.stdout
    assert "--project <DIR>" in help_res.stdout
    assert "--codex-home <DIR>" in help_res.stdout
    assert "--socket <PATH>" in help_res.stdout
    assert "--pid <PID>" in help_res.stdout
    assert not help_res.stderr

    caps_res = run_cli(["codex", "bindings"], env=env_1, cwd=proj)
    assert caps_res.returncode == 0, caps_res.stderr
    caps = json.loads(caps_res.stdout)["result"]
    inst_cap = caps["interfaces"]["process"]["instance.process.list"]
    assert inst_cap["implemented"] is True, inst_cap
    assert inst_cap["available"] is True, inst_cap
    assert inst_cap["requires_instance"] is False, inst_cap
    assert inst_cap["command"] == "process instance list", inst_cap
    assert caps["commands"]["process instance list"] == "instance.process.list"
    input_names = {entry["name"]: entry for entry in inst_cap["contract"]["inputs"]}
    assert set(input_names) == {"project", "codex-home", "socket", "pid"}, input_names
    assert input_names["pid"]["required"] is False, input_names["pid"]
    assert input_names["pid"]["values"] == ["PID"], input_names["pid"]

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
        namespace="process", binding="instance.process.list",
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

    empty_pid = run_cli(
        ["codex", f"--trace={trace_file}", "process", "instance", "list", "--pid", "2147483647"],
        env=env_1,
        cwd=proj,
    )
    assert empty_pid.returncode == 0, empty_pid.stderr
    assert json.loads(empty_pid.stdout)["result"] == {"instances": []}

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

        unrel_pid_res = run_cli(
            ["codex", "process", "instance", "list", "--pid", str(unrelated_proc.pid)],
            env=env_1,
            cwd=proj,
        )
        assert unrel_pid_res.returncode == 0, unrel_pid_res.stderr
        assert json.loads(unrel_pid_res.stdout)["result"] == {"instances": []}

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

            # Query by --pid alone across all instance kinds.
            for target_pid, expected_row in (
                (daemon_1.pid, d1),
                (stdio_proc.pid, st),
                (ws_proc.pid, ws),
                (tui_proc.pid, cli),
            ):
                pid_res = run_cli(
                    ["codex", f"--trace={trace_file}", "process", "instance", "list", "--pid", str(target_pid)],
                    env=env_1,
                    cwd=other_proj,
                )
                assert pid_res.returncode == 0, pid_res.stderr
                assert not pid_res.stderr
                pid_rows = json.loads(pid_res.stdout)["result"]["instances"]
                assert len(pid_rows) == 1, (target_pid, pid_rows)
                row = pid_rows[0]
                assert row["pid"] == expected_row["pid"], row
                assert row["kind"] == expected_row["kind"], row
                assert Path(row["project"]).resolve() == proj, row
                assert row["terminal"] == expected_row["terminal"], row
                assert row["attachable"] == expected_row["attachable"], row
                assert row["attach_reason"] == expected_row["attach_reason"], row
                if expected_row["attachable"]:
                    assert Path(row["codex_home"]).resolve() == codex_home_1, row
                    assert Path(row["socket"]).exists(), row
                else:
                    assert row["socket"] is None and row["codex_home"] is None, row

            pid_other_res = run_cli(
                ["codex", "process", "instance", "list", "--pid", str(daemon_other.pid)],
                env=env_1,
                cwd=proj,
            )
            assert pid_other_res.returncode == 0, pid_other_res.stderr
            pid_other_rows = json.loads(pid_other_res.stdout)["result"]["instances"]
            assert len(pid_other_rows) == 1 and pid_other_rows[0]["pid"] == daemon_other.pid, pid_other_rows
            assert Path(pid_other_rows[0]["socket"]).resolve() == sock_3.resolve(), pid_other_rows
            assert pid_other_rows[0]["attachable"] is True, pid_other_rows

            # Selector combinations and mismatch semantics with --pid.
            for match_args in (
                ["--pid", str(daemon_1.pid), "--project", str(proj)],
                ["--pid", str(daemon_1.pid), "--codex-home", str(codex_home_1)],
                ["--pid", str(daemon_1.pid), "--socket", str(sock_1)],
            ):
                comb_res = run_cli(["codex", "process", "instance", "list", *match_args], env=env_1, cwd=proj)
                assert comb_res.returncode == 0, (match_args, comb_res.stderr)
                comb_rows = json.loads(comb_res.stdout)["result"]["instances"]
                assert len(comb_rows) == 1 and comb_rows[0]["pid"] == daemon_1.pid, (match_args, comb_rows)

            for mismatch_args in (
                ["--pid", str(daemon_1.pid), "--project", str(other_proj)],
                ["--pid", str(daemon_1.pid), "--codex-home", str(codex_home_3)],
                ["--pid", str(daemon_1.pid), "--socket", str(sock_3)],
                ["--pid", str(daemon_other.pid), "--socket", str(sock_1)],
                ["--pid", str(stdio_proc.pid), "--socket", str(sock_1)],
                ["--pid", str(daemon_1.pid), "--socket", str(missing_sock)],
            ):
                mis_res = run_cli(["codex", "process", "instance", "list", *mismatch_args], env=env_1, cwd=proj)
                assert mis_res.returncode == 0, (mismatch_args, mis_res.stderr)
                assert json.loads(mis_res.stdout)["result"] == {"instances": []}, (mismatch_args, mis_res.stdout)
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
        ["process", "instance", "list", "--pid", "1234", "--codex-home", str(codex_home_1), "--socket", str(sock_1)],
        ["process", "instance", "list", "--project", str(regular_file)],
        ["process", "instance", "list", "--codex-home", str(regular_file)],
        ["process", "instance", "list", "--socket", str(regular_file)],
        ["process", "instance", "list", "--socket", f"unix://{sock_1}"],
        ["process", "instance", "list", "--pid="],
        ["process", "instance", "list", "--pid", "0"],
        ["process", "instance", "list", "--pid", "1"],
        ["process", "instance", "list", "--pid", "-1"],
        ["process", "instance", "list", "--pid=-1"],
        ["process", "instance", "list", "--pid", "+123"],
        ["process", "instance", "list", "--pid", "0123"],
        ["process", "instance", "list", "--pid", "abc"],
        ["process", "instance", "list", "--pid", "2147483648"],
    ):
        bad_res = run_cli(["codex", *bad], env=env_1, cwd=proj)
        assert bad_res.returncode != 0 and not bad_res.stdout, (bad, bad_res.returncode, bad_res.stderr)

    # 6. Integrated regressions: daemon vs thread cwd mismatch (custom & default socket),
    #    non-attachable exec writer, and custom socket overwrite mismatch.
    with CodexFixture() as fx:
        dir_a = fx.root / "dir_a"
        dir_b = fx.root / "dir_b"
        dir_a.mkdir(mode=0o700)
        dir_b.mkdir(mode=0o700)
        with (fx.codex_home / "config.toml").open("a", encoding="utf-8") as cfg:
            cfg.write(
                f'\n[projects."{dir_a}"]\ntrust_level = "trusted"\n'
                f'\n[projects."{dir_b}"]\ntrust_level = "trusted"\n'
            )

        # 6a. Custom --listen unix://<custom_sock> in dir_a with persisted thread cwd=dir_b.
        custom_sock = root / "custom.sock"
        custom_daemon = subprocess.Popen(
            ["codex", "app-server", "--listen", f"unix://{custom_sock}"],
            cwd=dir_a,
            env=fx.env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            start_new_session=True,
        )
        try:
            wait_for_socket(custom_sock, custom_daemon)
            ws = LocalDaemonWs(custom_sock)
            try:
                started = ws.call("thread/start", {"cwd": str(dir_b), "ephemeral": False})
                tid_custom = started["thread"]["id"]
                fx.server.queue_text("custom-cwd-mismatch-ok")
                ws.call(
                    "turn/start",
                    {"threadId": tid_custom, "input": [{"type": "text", "text": "hello"}]},
                )
                deadline = time.monotonic() + 15.0
                while time.monotonic() < deadline:
                    state = ws.call("thread/read", {"threadId": tid_custom, "includeTurns": False})
                    if state["thread"]["status"]["type"] == "idle" and fx.server.requests:
                        break
                    time.sleep(0.05)
                else:
                    raise AssertionError("custom daemon turn did not finish")
            finally:
                ws.close()

            writer_res = fx.run_cmd(
                [binary, "codex", "process", "thread", "writer", "--codex-home", str(fx.codex_home), "--thread", tid_custom]
            )
            assert writer_res.returncode == 0, writer_res.stderr
            assert json.loads(writer_res.stdout)["result"]["holder_pids"] == [custom_daemon.pid]

            miss_proj = fx.run_cmd(
                [binary, "codex", "process", "instance", "list", "--project", str(dir_b)]
            )
            assert miss_proj.returncode == 0 and json.loads(miss_proj.stdout)["result"] == {"instances": []}

            miss_home = fx.run_cmd(
                [binary, "codex", "process", "instance", "list", "--codex-home", str(fx.codex_home)]
            )
            assert miss_home.returncode == 0 and json.loads(miss_home.stdout)["result"] == {"instances": []}

            hit_pid = fx.run_cmd(
                [binary, "codex", f"--trace={trace_file}", "process", "instance", "list", "--pid", str(custom_daemon.pid)]
            )
            assert hit_pid.returncode == 0, hit_pid.stderr
            hit_rows = json.loads(hit_pid.stdout)["result"]["instances"]
            assert len(hit_rows) == 1, hit_rows
            hit = hit_rows[0]
            assert hit["kind"] == "daemon" and hit["attachable"] is True, hit
            assert hit["attach_reason"] == "control_socket_ready", hit
            assert Path(hit["project"]).resolve() == dir_a, hit
            assert Path(hit["codex_home"]).resolve() == fx.codex_home, hit
            assert Path(hit["socket"]).resolve() == custom_sock.resolve(), hit

            loaded = fx.run_cmd(
                [binary, "codex", "app-server", "session", "loaded", "--socket", hit["socket"]]
            )
            assert loaded.returncode == 0, loaded.stderr
            assert tid_custom in json.loads(loaded.stdout)["result"]["threads"]

            turn_status = fx.run_cmd(
                [binary, "codex", "app-server", "turn", "status", "--socket", hit["socket"], "--thread", tid_custom]
            )
            assert turn_status.returncode == 0, turn_status.stderr
            status_result = json.loads(turn_status.stdout)["result"]
            assert status_result["loaded"] is True and status_result["latest_turn"]["status"] == "completed", status_result
        finally:
            stop_proc(custom_daemon)

        # 6b. Default --listen unix:// in dir_a with persisted thread cwd=dir_b.
        default_home = root / "c_def"
        default_home.mkdir(mode=0o700)
        write_codex_config(default_home, (dir_a, dir_b), base_url=fx.server.base_url)
        default_ctrl = default_home / "app-server-control"
        default_ctrl.mkdir(mode=0o700)
        default_sock = default_ctrl / "app-server-control.sock"
        default_env = dict(fx.env, CODEX_HOME=str(default_home), CODEX_SQLITE_HOME=str(default_home))
        default_daemon = subprocess.Popen(
            ["codex", "app-server", "--listen", "unix://"],
            cwd=dir_a,
            env=default_env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            start_new_session=True,
        )
        try:
            wait_for_socket(default_sock, default_daemon)
            fx.server.clear_requests()
            ws = LocalDaemonWs(default_sock)
            try:
                started = ws.call("thread/start", {"cwd": str(dir_b), "ephemeral": False})
                tid_default = started["thread"]["id"]
                fx.server.queue_text("default-cwd-mismatch-ok")
                ws.call(
                    "turn/start",
                    {"threadId": tid_default, "input": [{"type": "text", "text": "hello"}]},
                )
                deadline = time.monotonic() + 15.0
                while time.monotonic() < deadline:
                    state = ws.call("thread/read", {"threadId": tid_default, "includeTurns": False})
                    if state["thread"]["status"]["type"] == "idle" and fx.server.requests:
                        break
                    time.sleep(0.05)
                else:
                    raise AssertionError("default daemon turn did not finish")
            finally:
                ws.close()

            hit_default = run_cli(
                ["codex", f"--trace={trace_file}", "process", "instance", "list", "--pid", str(default_daemon.pid)],
                env=default_env,
                cwd=dir_b,
            )
            assert hit_default.returncode == 0, hit_default.stderr
            def_rows = json.loads(hit_default.stdout)["result"]["instances"]
            assert len(def_rows) == 1, def_rows
            def_row = def_rows[0]
            assert def_row["kind"] == "daemon" and def_row["attachable"] is True, def_row
            assert def_row["attach_reason"] == "control_socket_ready", def_row
            assert Path(def_row["project"]).resolve() == dir_a, def_row
            assert Path(def_row["codex_home"]).resolve() == default_home, def_row
            assert Path(def_row["socket"]).exists(), def_row

            turn_status = run_cli(
                ["codex", "app-server", "turn", "status", "--socket", def_row["socket"], "--thread", tid_default],
                env=default_env,
                cwd=dir_b,
            )
            assert turn_status.returncode == 0, turn_status.stderr
            status_result = json.loads(turn_status.stdout)["result"]
            assert status_result["loaded"] is True and status_result["latest_turn"]["status"] == "completed", status_result
        finally:
            stop_proc(default_daemon)

        # 6c. Custom socket symlink mismatch: never attribute daemon_b's socket to daemon_a.
        shared_sock = root / "shared.sock"
        sock_b = root / "sock_b.sock"
        home_a = fx.root / "home_a"
        home_b = fx.root / "home_b"
        for ch in (home_a, home_b):
            ch.mkdir(mode=0o700)
            write_codex_config(ch, (dir_a,))
        env_a = dict(fx.env, CODEX_HOME=str(home_a), CODEX_SQLITE_HOME=str(home_a))
        env_b = dict(fx.env, CODEX_HOME=str(home_b), CODEX_SQLITE_HOME=str(home_b))
        daemon_a = subprocess.Popen(
            ["codex", "app-server", "--listen", f"unix://{shared_sock}"],
            cwd=dir_a,
            env=env_a,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            start_new_session=True,
        )
        daemon_b = None
        try:
            wait_for_socket(shared_sock, daemon_a)
            daemon_b = subprocess.Popen(
                ["codex", "app-server", "--listen", f"unix://{sock_b}"],
                cwd=dir_a,
                env=env_b,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
                start_new_session=True,
            )
            wait_for_socket(sock_b, daemon_b)
            shared_sock.unlink()
            shared_sock.symlink_to(sock_b.resolve())

            probe_b = run_cli(
                ["codex", "process", "instance", "list", "--pid", str(daemon_b.pid)],
                env=env_b,
                cwd=dir_a,
            )
            assert probe_b.returncode == 0, probe_b.stderr
            b_rows = json.loads(probe_b.stdout)["result"]["instances"]
            assert len(b_rows) == 1 and b_rows[0]["attachable"] is True, b_rows
            assert Path(b_rows[0]["codex_home"]).resolve() == home_b, b_rows
            assert Path(b_rows[0]["socket"]).resolve() == sock_b.resolve(), b_rows

            probe_a = run_cli(
                ["codex", "process", "instance", "list", "--pid", str(daemon_a.pid)],
                env=env_a,
                cwd=dir_a,
            )
            assert probe_a.returncode == 0, probe_a.stderr
            a_rows = json.loads(probe_a.stdout)["result"]["instances"]
            assert len(a_rows) == 1, a_rows
            assert a_rows[0]["attachable"] is False, a_rows
            assert a_rows[0]["attach_reason"] == "control_socket_unavailable", a_rows
            assert a_rows[0]["socket"] is None and a_rows[0]["codex_home"] is None, a_rows

            mismatch_ab = run_cli(
                ["codex", "process", "instance", "list", "--pid", str(daemon_a.pid), "--socket", str(shared_sock)],
                env=env_a,
                cwd=dir_a,
            )
            assert mismatch_ab.returncode == 0, mismatch_ab.stderr
            assert json.loads(mismatch_ab.stdout)["result"] == {"instances": []}, mismatch_ab.stdout
        finally:
            if daemon_b is not None:
                stop_proc(daemon_b)
            stop_proc(daemon_a)

    # 6d. Non-attachable codex exec writer identified by holder_pids -> --pid reports kind="exec", attachable=False.
    exec_started = threading.Event()
    exec_release = threading.Event()

    def exec_respond(_):
        exec_started.set()
        assert exec_release.wait(25)
        return text_response("exec-writer-ok")

    with CodexFixture(responder=exec_respond) as fx_exec:
        exec_proc = subprocess.Popen(
            ["codex", "exec", "--strict-config", "--skip-git-repo-check", "--json", "exec-writer-probe"],
            cwd=fx_exec.project,
            env=fx_exec.env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        try:
            assert exec_started.wait(15), "exec writer did not reach loopback endpoint"
            lock_path, = (fx_exec.codex_home / "thread-writer-locks").glob(
                "????????-????-????-????-????????????.lock"
            )
            writer_res = fx_exec.run_cmd(
                [binary, "codex", "process", "thread", "writer", "--codex-home", str(fx_exec.codex_home), "--thread", lock_path.stem]
            )
            assert writer_res.returncode == 0, writer_res.stderr
            assert json.loads(writer_res.stdout)["result"]["holder_pids"] == [exec_proc.pid]

            exec_inst = fx_exec.run_cmd(
                [binary, "codex", f"--trace={trace_file}", "process", "instance", "list", "--pid", str(exec_proc.pid)]
            )
            assert exec_inst.returncode == 0, exec_inst.stderr
            exec_rows = json.loads(exec_inst.stdout)["result"]["instances"]
            assert len(exec_rows) == 1, exec_rows
            erow = exec_rows[0]
            assert erow["pid"] == exec_proc.pid, erow
            assert erow["kind"] == "exec", erow
            assert erow["attachable"] is False, erow
            assert erow["attach_reason"] == "no_control_socket", erow
            assert erow["socket"] is None and erow["codex_home"] is None, erow
        finally:
            exec_release.set()
            _out, err = exec_proc.communicate(timeout=20)
        assert exec_proc.returncode == 0, err
        gone_res = fx_exec.run_cmd(
            [binary, "codex", "process", "instance", "list", "--pid", str(exec_proc.pid)]
        )
        assert gone_res.returncode == 0 and json.loads(gone_res.stdout)["result"] == {"instances": []}

    trace_lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
    assert (
        dict(
            harness="codex",
            namespace="process", binding="instance.process.list",
            implementation="local-process",
            outcome="observed",
        )
        in trace_lines
    )
