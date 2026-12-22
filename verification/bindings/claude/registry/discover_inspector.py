"""Integrated disposable Claude test for opt-in --discover-inspector discovery."""
from verification.catalog import load
from verification.versions import installed_version

MEMBERS = ["session.discover"]

import errno
import fcntl
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import select
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time

sys.dont_write_bytecode = True
from verification.fixtures.claude.fixture import Messages, harnctl

CLI_BIN = "/Users/louisantonini/dev/harnview/node_modules/.bin"


def _build_env(home: Path, config: Path, port: int) -> dict[str, str]:
    path_parts = [p for p in os.environ.get("PATH", "").split(os.pathsep) if p and p != CLI_BIN]
    return {
        "PATH": os.pathsep.join([CLI_BIN, *path_parts]),
        "HOME": str(home),
        "TMPDIR": str(home),
        "CLAUDE_CONFIG_DIR": str(config),
        "ANTHROPIC_AUTH_TOKEN": "local-test",
        "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{port}",
        "DISABLE_AUTOUPDATER": "1",
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
        "TERM": "xterm-256color",
    }


def _start_pty(cmd: list[str], cwd: Path, env: dict[str, str]) -> tuple[subprocess.Popen, int]:
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
    proc = subprocess.Popen(
        cmd,
        cwd=cwd,
        env=env,
        stdin=slave,
        stdout=slave,
        stderr=slave,
        start_new_session=True,
    )
    os.close(slave)
    return proc, master


def _stop_pty(proc: subprocess.Popen | None, master: int) -> None:
    try:
        if proc is not None and proc.poll() is None:
            for sig, wait_s in ((signal.SIGTERM, 3.0), (signal.SIGKILL, 3.0)):
                for fn in (os.killpg, os.kill):
                    try:
                        fn(proc.pid, sig)
                    except (ProcessLookupError, PermissionError):
                        pass
                try:
                    proc.wait(timeout=wait_s)
                    break
                except subprocess.TimeoutExpired:
                    continue
    finally:
        if master != -1:
            try:
                os.close(master)
            except OSError:
                pass


def _drain(master: int, duration: float = 0.05) -> None:
    end = time.monotonic() + duration
    while True:
        remaining = max(0.0, min(end - time.monotonic(), 0.05))
        if not select.select([master], [], [], remaining)[0]:
            if time.monotonic() >= end:
                break
            continue
        try:
            chunk = os.read(master, 8192)
        except OSError as exc:
            if exc.errno in (errno.EIO, errno.EBADF):
                break
            raise
        if not chunk:
            break
        if b"\x1b[6n" in chunk:
            try:
                os.write(master, b"\x1b[1;1R")
            except OSError:
                pass


def _invoke(env: dict[str, str], cwd: Path, *args: str, timeout: float = 15.0) -> subprocess.CompletedProcess:
    return subprocess.run(
        [*harnctl, *args],
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=timeout,
    )


def _wait_ready(
    env: dict[str, str],
    proj: Path,
    procs: list[tuple[subprocess.Popen, int]],
    expected_count: int,
) -> list[dict]:
    deadline = time.monotonic() + 20.0
    while time.monotonic() < deadline:
        for proc, master in procs:
            _drain(master, 0.05)
            assert proc.poll() is None, f"claude pid={proc.pid} exited early ({proc.returncode})"
        res = _invoke(env, proj, "registry", "session", "discover", "--project", str(proj))
        assert res.returncode == 0, res.stderr
        rows = json.loads(res.stdout)["result"]["sessions"]
        if len(rows) == expected_count and all(r["status"] == "idle" for r in rows):
            return rows
        time.sleep(0.05)
    raise AssertionError("timed out waiting for disposable claude sessions")


def run_test(home: Path, port: int) -> None:
    os.chmod(home, 0o700)
    config = home / ".claude"
    config.mkdir(mode=0o700)
    proj_a = home / "proj-a"
    proj_b = home / "proj-b"
    sock_dir = home / "s"
    proj_a.mkdir(mode=0o700)
    proj_b.mkdir(mode=0o700)
    sock_dir.mkdir(mode=0o700)
    sock_a = (sock_dir / "a.sock").resolve()
    sock_c = (sock_dir / "c.sock").resolve()
    unrelated_sock = (sock_dir / "unrelated.sock").resolve()
    unrelated_srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    unrelated_srv.bind(str(unrelated_sock))
    unrelated_srv.listen(4)
    unrelated_srv.settimeout(0.1)
    unrelated_hits: list[float] = []
    stop_unrelated = threading.Event()

    def _watch_unrelated() -> None:
        while not stop_unrelated.is_set():
            try:
                conn, _ = unrelated_srv.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            unrelated_hits.append(time.monotonic())
            conn.close()

    unrelated_thread = threading.Thread(target=_watch_unrelated, daemon=True)
    unrelated_thread.start()

    env = _build_env(home, config, port)
    installed = installed_version("claude")
    assert installed == load("claude")[0]["revision"], installed

    (config / ".claude.json").write_text(
        json.dumps(
            {
                "hasCompletedOnboarding": True,
                "theme": "dark",
                "lastOnboardingVersion": installed,
                "projects": {
                    str(proj_a): {"hasTrustDialogAccepted": True},
                    str(proj_b): {"hasTrustDialogAccepted": True},
                },
            }
        ),
        encoding="utf-8",
    )

    proc_a = proc_b = proc_c = None
    master_a = master_b = master_c = -1
    try:
        # Launch instrumented A, ordinary sibling B, and instrumented C in proj_a.
        proc_a, master_a = _start_pty(
            [*harnctl, "cli", "launch", "--inspect-socket", str(sock_a), "--", "--permission-mode", "acceptEdits"],
            proj_a,
            env,
        )
        proc_b, master_b = _start_pty(
            ["claude", "--permission-mode", "acceptEdits"],
            proj_a,
            env,
        )
        proc_c, master_c = _start_pty(
            [*harnctl, "cli", "launch", "--inspect-socket", str(sock_c), "--", "--permission-mode", "acceptEdits"],
            proj_a,
            env,
        )

        _wait_ready(
            env,
            proj_a,
            [(proc_a, master_a), (proc_b, master_b), (proc_c, master_c)],
            3,
        )

        # Wait until both inspector sockets are listening and verified via --discover-inspector.
        by_pid = None
        deadline = time.monotonic() + 20.0
        while time.monotonic() < deadline:
            for m in (master_a, master_b, master_c):
                _drain(m, 0.05)
            res = _invoke(env, proj_a, "registry", "session", "discover", "--project", str(proj_a), "--discover-inspector")
            assert res.returncode == 0, res.stderr
            body = json.loads(res.stdout)
            rows = body["result"]["sessions"]
            candidate_map = {r["pid"]: r for r in rows}
            if (
                len(candidate_map) == 3
                and candidate_map[proc_a.pid]["attachment"]["available"]
                and candidate_map[proc_c.pid]["attachment"]["available"]
            ):
                by_pid = candidate_map
                break
            time.sleep(0.05)
        assert by_pid is not None, "timed out waiting for --discover-inspector attachment"

        # 1. Default path must NOT probe sockets implicitly.
        default_res = _invoke(env, proj_a, "registry", "session", "discover", "--project", str(proj_a))
        assert default_res.returncode == 0, default_res.stderr
        for row in json.loads(default_res.stdout)["result"]["sessions"]:
            assert row["attachment"] == {
                "available": False,
                "kind": "inspector",
                "reason": "inspector_not_activated_or_unspecified",
                "socket": None,
            }, row

        # 2. --discover-inspector resolves instrumented A & C and keeps ordinary sibling B unattached.
        assert by_pid[proc_a.pid]["attachment"] == {
            "available": True,
            "kind": "inspector",
            "reason": None,
            "socket": str(sock_a),
        }
        assert by_pid[proc_c.pid]["attachment"] == {
            "available": True,
            "kind": "inspector",
            "reason": None,
            "socket": str(sock_c),
        }
        assert by_pid[proc_b.pid]["attachment"] == {
            "available": False,
            "kind": "inspector",
            "reason": "inspector_not_activated_or_unspecified",
            "socket": None,
        }

        # 3. --instance scoping works for both instrumented and ordinary instances.
        inst_a = _invoke(
            env,
            proj_a,
            "registry",
            "session",
            "discover",
            "--instance",
            by_pid[proc_a.pid]["id"],
            "--discover-inspector",
        )
        assert inst_a.returncode == 0, inst_a.stderr
        inst_a_rows = json.loads(inst_a.stdout)["result"]["sessions"]
        assert len(inst_a_rows) == 1 and inst_a_rows[0]["attachment"]["socket"] == str(sock_a)

        inst_b = _invoke(
            env,
            proj_a,
            "registry",
            "session",
            "discover",
            "--instance",
            by_pid[proc_b.pid]["id"],
            "--discover-inspector",
        )
        assert inst_b.returncode == 0, inst_b.stderr
        inst_b_rows = json.loads(inst_b.stdout)["result"]["sessions"]
        assert len(inst_b_rows) == 1 and inst_b_rows[0]["attachment"] == {
            "available": False,
            "kind": "inspector",
            "reason": "inspector_not_activated_or_unspecified",
            "socket": None,
        }

        # 4. Discovered socket is immediately usable for runtime read + instance verification.
        draft_a = _invoke(
            env,
            proj_a,
            "runtime",
            "inspect",
            "draft",
            "--socket",
            inst_a_rows[0]["attachment"]["socket"],
            "--instance",
            by_pid[proc_a.pid]["id"],
        )
        assert draft_a.returncode == 0, draft_a.stderr
        assert json.loads(draft_a.stdout)["result"]["cursor_offset"] == 0

        # Cross-instance mismatch fails closed.
        mismatch = _invoke(
            env,
            proj_a,
            "runtime",
            "inspect",
            "draft",
            "--socket",
            str(sock_a),
            "--instance",
            by_pid[proc_b.pid]["id"],
        )
        assert mismatch.returncode != 0 and not mismatch.stdout

        # 5. Negative CLI guards + sibling project scoping.
        for bad in (
            ("registry", "session", "discover", "--discover-inspector"),
            ("registry", "session", "discover", "--project", str(proj_a), "--socket", str(sock_a), "--discover-inspector"),
            ("registry", "session", "discover", "--instance", "", "--discover-inspector"),
        ):
            fail = _invoke(env, proj_a, *bad)
            assert fail.returncode != 0 and not fail.stdout, (bad, fail.returncode, fail.stdout)

        other = _invoke(env, proj_b, "registry", "session", "discover", "--project", str(proj_b), "--discover-inspector")
        assert other.returncode == 0, other.stderr
        other_res = json.loads(other.stdout)["result"]
        assert other_res["sessions"] == [] and other_res["skipped"]["other_project"] >= 3

        # 6. Terminate instrumented A (leaving sock_a residue on disk); B & C remain healthy and A is filtered as stale.
        _stop_pty(proc_a, master_a)
        master_a = -1
        after_a = _invoke(env, proj_a, "registry", "session", "discover", "--project", str(proj_a), "--discover-inspector")
        assert after_a.returncode == 0, after_a.stderr
        after_a_res = json.loads(after_a.stdout)["result"]
        after_pids = {r["pid"]: r for r in after_a_res["sessions"]}
        assert set(after_pids) == {proc_b.pid, proc_c.pid}, after_pids
        assert after_a_res["skipped"]["stale"] >= 1
        assert unrelated_hits == [], f"discover contacted unrelated same-directory socket: {unrelated_hits}"
    finally:
        stop_unrelated.set()
        try:
            unrelated_srv.close()
        except OSError:
            pass
        unrelated_thread.join(timeout=2.0)
        for proc, master in ((proc_a, master_a), (proc_b, master_b), (proc_c, master_c)):
            if master != -1:
                _stop_pty(proc, master)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-disc-optin-") as tmp, ThreadingHTTPServer(
        ("127.0.0.1", 0), Messages
    ) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            run_test(Path(tmp).resolve(), server.server_port)
        finally:
            server.shutdown()
