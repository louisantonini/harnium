"""Opt-in --discover-inspector leaves no residue and preserves live/exited targets."""

MEMBERS = ["session.discover"]

import fcntl
import json
import os
from pathlib import Path
import pty
import select
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from filesystem_fixture import snapshot
from native_write_fixture import LoopbackEndpoint, build_env, install_deadline, run_bounded

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE_ARG = f"--trace={Path(sys.argv[2]).resolve()}" if len(sys.argv) > 2 else None
CLI = [str(BINARY), "claude", *([TRACE_ARG] if TRACE_ARG else [])]
CLI_BIN = "/Users/louisantonini/dev/harnview/node_modules/.bin"


def _with_claude_path(env: dict[str, str]) -> dict[str, str]:
    path_parts = [p for p in env.get("PATH", "").split(os.pathsep) if p and p != CLI_BIN]
    out = dict(env)
    out["PATH"] = os.pathsep.join([CLI_BIN, *path_parts])
    return out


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


def _drain_pty(master: int, duration: float = 0.05) -> None:
    end = time.monotonic() + duration
    while True:
        remaining = max(0.0, min(end - time.monotonic(), 0.05))
        if not select.select([master], [], [], remaining)[0]:
            if time.monotonic() >= end:
                break
            continue
        try:
            chunk = os.read(master, 8192)
        except OSError:
            break
        if not chunk:
            break
        if b"\x1b[6n" in chunk:
            try:
                os.write(master, b"\x1b[1;1R")
            except OSError:
                pass


def _stop_pty(proc: subprocess.Popen | None, master: int, sig: int = signal.SIGTERM) -> None:
    try:
        if proc is not None and proc.poll() is None:
            for cur_sig, wait_s in ((sig, 3.0), (signal.SIGKILL, 3.0)):
                for fn in (os.killpg, os.kill):
                    try:
                        fn(proc.pid, cur_sig)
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


def main() -> None:
    install_deadline(120)

    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-cu-disc-optin-") as tmp, LoopbackEndpoint() as srv:
        os.chmod(tmp, 0o700)
        root = Path(tmp).resolve()
        home = root / "home"
        config = root / ".claude"
        proj = root / "proj"
        sock_dir = root / "s"
        tmpdir = root / "tmp"
        for d in (home, config, proj, sock_dir, tmpdir):
            d.mkdir(mode=0o700, exist_ok=True)
        (proj / "marker.txt").write_text("keep-unchanged\n", encoding="utf-8")

        env = _with_claude_path(build_env(home, config, tmpdir, srv.port))
        env["TERM"] = "xterm-256color"
        caps = json.loads(run_bounded([*CLI, "bindings"], cwd=root, env=env, timeout=15.0).stdout)["result"]

        (config / ".claude.json").write_text(
            json.dumps(
                {
                    "hasCompletedOnboarding": True,
                    "theme": "dark",
                    "lastOnboardingVersion": caps["installed_version"],
                    "projects": {str(proj): {"hasTrustDialogAccepted": True}},
                }
            ),
            encoding="utf-8",
        )

        sock_a = sock_dir / "a.sock"
        proc_a = proc_b = None
        master_a = master_b = -1
        try:
            proc_a, master_a = _start_pty(
                [str(BINARY), "claude", "cli", "launch", "--inspect-socket", str(sock_a), "--", "--permission-mode", "acceptEdits"],
                proj,
                env,
            )
            proc_b, master_b = _start_pty(["claude", "--permission-mode", "acceptEdits"], proj, env)

            rows = None
            deadline = time.monotonic() + 20.0
            while time.monotonic() < deadline:
                _drain_pty(master_a, 0.05)
                _drain_pty(master_b, 0.05)
                assert proc_a.poll() is None and proc_b.poll() is None
                res = run_bounded(
                    [*CLI, "registry", "session", "discover", "--project", str(proj), "--discover-inspector"],
                    cwd=proj,
                    env=env,
                    timeout=10.0,
                )
                assert res.returncode == 0, res.stderr
                candidate = json.loads(res.stdout)["result"]["sessions"]
                by_pid = {r["pid"]: r for r in candidate}
                if len(by_pid) == 2 and all(r["status"] == "idle" for r in candidate) and by_pid[proc_a.pid]["attachment"]["available"]:
                    rows = by_pid
                    break
                time.sleep(0.05)
            assert rows is not None, "timed out waiting for instrumented + ordinary sibling"

            proj_before = snapshot(proj)
            home_before = snapshot(home)
            sessions_before = snapshot(config / "sessions")
            socks_before = snapshot(sock_dir)

            # Repeat project-scoped and instance-scoped reads plus fail-closed guard checks.
            proj_read = run_bounded(
                [*CLI, "registry", "session", "discover", "--project", str(proj), "--discover-inspector"],
                cwd=proj,
                env=env,
                timeout=10.0,
            )
            assert proj_read.returncode == 0 and proj_read.stderr == ""
            proj_sessions = {r["pid"]: r for r in json.loads(proj_read.stdout)["result"]["sessions"]}
            assert proj_sessions[proc_a.pid]["attachment"]["socket"] == str(sock_a)
            assert proj_sessions[proc_b.pid]["attachment"]["available"] is False

            inst_read = run_bounded(
                [*CLI, "registry", "session", "discover", "--instance", rows[proc_a.pid]["id"], "--discover-inspector"],
                cwd=proj,
                env=env,
                timeout=10.0,
            )
            assert inst_read.returncode == 0 and inst_read.stderr == ""
            assert json.loads(inst_read.stdout)["result"]["sessions"][0]["attachment"]["socket"] == str(sock_a)

            for bad in (
                ["--discover-inspector"],
                ["--project", str(proj), "--socket", str(sock_a), "--discover-inspector"],
            ):
                fail = run_bounded([*CLI, "registry", "session", "discover", *bad], cwd=proj, env=env, timeout=10.0)
                assert fail.returncode != 0 and not fail.stdout

            assert snapshot(proj) == proj_before
            assert snapshot(home) == home_before
            assert snapshot(config / "sessions") == sessions_before
            assert snapshot(sock_dir) == socks_before
            assert proc_a.poll() is None and proc_b.poll() is None

            # Stop both sessions (A via SIGTERM, B via SIGKILL), leaving dead socket residue in sock_dir.
            _stop_pty(proc_a, master_a, signal.SIGTERM)
            master_a = -1
            _stop_pty(proc_b, master_b, signal.SIGKILL)
            master_b = -1

            post_exit_before = snapshot(root)
            after = run_bounded(
                [*CLI, "registry", "session", "discover", "--project", str(proj), "--discover-inspector"],
                cwd=proj,
                env=env,
                timeout=10.0,
            )
            assert after.returncode == 0, after.stderr
            after_res = json.loads(after.stdout)["result"]
            assert after_res["sessions"] == [] and after_res["skipped"]["stale"] >= 2
            assert snapshot(root) == post_exit_before
            assert all(req == ("CONNECT", "downloads.claude.ai:443") for req in srv.blocked_reqs), srv.blocked_reqs
            assert not srv.messages_reqs, srv.messages_reqs
        finally:
            _stop_pty(proc_a, master_a, signal.SIGKILL)
            _stop_pty(proc_b, master_b, signal.SIGKILL)


if __name__ == "__main__":
    main()
