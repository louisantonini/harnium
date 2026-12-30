"""Shared disposable foreground daemon, PTY attach, and process-identity helpers for claude cli attach/stop."""

import errno
import fcntl
import hashlib
import json
import os
from pathlib import Path
import pty
import select
import signal
import struct
import subprocess
import termios
import time

from verification.fixtures.claude.native_write_fixture import assert_no_owned_survivors, run_bounded

VALID_OUTCOMES = {"observed", "handoff_requested", "confirmed", "dispatched", "queued", "streamed"}


def expected_daemon_sock_dir(config: Path) -> Path:
    resolved = str(config.resolve())
    sock_hash = hashlib.sha256(resolved.encode("utf-8")).hexdigest()[:8]
    return Path(f"/tmp/cc-daemon-{os.getuid()}") / sock_hash


def snapshot_cc_daemon_siblings(exclude_name: str) -> dict[str, tuple[str, ...]]:
    base = Path(f"/tmp/cc-daemon-{os.getuid()}")
    if not base.exists():
        return {}
    out: dict[str, tuple[str, ...]] = {}
    for entry in sorted(base.iterdir()):
        if entry.name == exclude_name:
            continue
        if entry.is_dir():
            try:
                children = tuple(sorted(p.name for p in entry.iterdir()))
            except OSError:
                children = ()
            out[entry.name] = children
    return out


def verify_cc_daemon_siblings_untouched(before: dict[str, tuple[str, ...]], exclude_name: str) -> None:
    after = snapshot_cc_daemon_siblings(exclude_name)
    for name, children in before.items():
        assert name in after, f"pre-existing daemon dir vanished: {name}"
        assert after[name] == children, f"pre-existing daemon dir modified: {name} before={children} after={after[name]}"


def ps_identity(pid: int) -> dict | None:
    res = subprocess.run(
        ["ps", "-p", str(pid), "-o", "pid=,ppid=,pgid=,stat=,comm="],
        env=dict(os.environ, TZ="UTC", LC_ALL="C"),
        capture_output=True,
        text=True,
        timeout=5,
    )
    out = res.stdout.strip()
    if res.returncode != 0 or not out:
        return None
    parts = out.split(None, 4)
    if len(parts) < 5:
        return None
    lstart = subprocess.run(
        ["ps", "-p", str(pid), "-o", "lstart="],
        env=dict(os.environ, TZ="UTC", LC_ALL="C"),
        capture_output=True,
        text=True,
        timeout=5,
    )
    return {
        "pid": int(parts[0]),
        "ppid": int(parts[1]),
        "pgid": int(parts[2]),
        "comm": parts[4].strip(),
        "lstart": lstart.stdout.strip() if lstart.returncode == 0 else "",
    }


def descendants_of(root_pid: int) -> list[int]:
    res = subprocess.run(
        ["ps", "-axo", "pid=,ppid="],
        capture_output=True,
        text=True,
        timeout=5,
    )
    if res.returncode != 0:
        return []
    by_ppid: dict[int, list[int]] = {}
    for line in res.stdout.splitlines():
        parts = line.split()
        if len(parts) != 2:
            continue
        try:
            pid, ppid = int(parts[0]), int(parts[1])
        except ValueError:
            continue
        by_ppid.setdefault(ppid, []).append(pid)
    found: list[int] = []
    queue = list(by_ppid.get(root_pid, []))
    seen = {root_pid}
    while queue:
        cur = queue.pop(0)
        if cur in seen:
            continue
        seen.add(cur)
        found.append(cur)
        queue.extend(by_ppid.get(cur, []))
    return found


def seed_isolated_config(config: Path, project: Path, revision: str) -> None:
    (config / ".claude.json").write_text(
        json.dumps(
            {
                "hasCompletedOnboarding": True,
                "theme": "dark",
                "lastOnboardingVersion": revision,
                "projects": {str(project): {"hasTrustDialogAccepted": True}},
            }
        ),
        encoding="utf-8",
    )
    mkt_dir = config / "plugins" / "marketplaces" / "claude-plugins-official" / ".claude-plugin"
    mkt_dir.mkdir(parents=True, exist_ok=True)
    (mkt_dir / "marketplace.json").write_text(
        json.dumps({"name": "claude-plugins-official", "owner": {"name": "Test"}, "plugins": []}),
        encoding="utf-8",
    )
    (config / "plugins" / "known_marketplaces.json").write_text(
        json.dumps(
            {
                "claude-plugins-official": {
                    "source": {"source": "github", "repo": "anthropics/claude-plugins-official"},
                    "installLocation": str(mkt_dir.parent),
                    "lastUpdated": "2026-12-20T00:00:00.000Z",
                }
            }
        ),
        encoding="utf-8",
    )


def assert_no_trace_credit(trace_path: Path) -> None:
    if not trace_path.exists():
        return
    for line in trace_path.read_text(encoding="utf-8").splitlines():
        if not line.strip():
            continue
        rec = json.loads(line)
        assert rec.get("outcome") not in VALID_OUTCOMES, f"unexpected trace credit on rejected invocation: {rec}"


def prove_daemon_scope_before_launch(config: Path, project: Path, env: dict[str, str]) -> Path:
    sock_dir = expected_daemon_sock_dir(config)
    assert not sock_dir.exists(), f"disposable sock_dir already exists before launch: {sock_dir}"
    assert not (config / "daemon").exists(), f"daemon dir already exists in {config}"

    st = run_bounded(["claude", "daemon", "status"], cwd=project, env=env, timeout=10.0)
    assert st.returncode != 0, (st.returncode, st.stdout, st.stderr)
    assert "not running" in st.stdout, st.stdout
    assert str(sock_dir) in st.stdout, f"daemon status sock_dir mismatch: expected {sock_dir} in {st.stdout!r}"
    assert "control.sock: unreachable" in st.stdout, st.stdout
    assert not sock_dir.exists(), f"daemon status unexpectedly created {sock_dir}"
    assert not (config / "daemon").exists(), f"daemon status unexpectedly created {config / 'daemon'}"
    return sock_dir


class DisposableBgDaemon:
    """Owned foreground `claude daemon run` scoped strictly to a disposable CLAUDE_CONFIG_DIR."""

    def __init__(self, config: Path, project: Path, env: dict[str, str]):
        self.config = config
        self.project = project
        self.env = env
        self.sock_dir = prove_daemon_scope_before_launch(config, project, env)
        self.siblings_before = snapshot_cc_daemon_siblings(self.sock_dir.name)
        self.proc: subprocess.Popen | None = None
        self.owned_pids: set[int] = set()

    def __enter__(self) -> "DisposableBgDaemon":
        self.proc = subprocess.Popen(
            ["claude", "daemon", "run"],
            cwd=self.project,
            env=self.env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            start_new_session=True,
        )
        self.owned_pids.add(self.proc.pid)

        deadline = time.monotonic() + 12.0
        while time.monotonic() < deadline:
            if self.proc.poll() is not None:
                out = self.proc.stdout.read() if self.proc.stdout else ""
                err = self.proc.stderr.read() if self.proc.stderr else ""
                raise RuntimeError(f"foreground daemon exited early ({self.proc.returncode}): {out} {err}")
            st = run_bounded(["claude", "daemon", "status"], cwd=self.project, env=self.env, timeout=5.0)
            if st.returncode == 0 and "control.sock: reachable" in st.stdout:
                assert f"pid:     {self.proc.pid}" in st.stdout, st.stdout
                assert "origin:  foreground" in st.stdout, st.stdout
                assert str(self.sock_dir) in st.stdout, st.stdout
                assert str(self.config) in st.stdout, st.stdout
                return self
            time.sleep(0.1)
        raise TimeoutError("timed out waiting for disposable foreground daemon")

    def track_tree(self, extra_pids: list[int] | None = None) -> None:
        if self.proc is not None:
            self.owned_pids.add(self.proc.pid)
            self.owned_pids.update(descendants_of(self.proc.pid))
        if extra_pids:
            self.owned_pids.update(extra_pids)

    def __exit__(self, exc_type, exc, tb) -> None:
        try:
            self.track_tree()
            try:
                rows = json.loads(
                    run_bounded(["claude", "agents", "--json", "--all"], cwd=self.project, env=self.env, timeout=8.0).stdout
                )
                for row in rows:
                    if isinstance(row.get("pid"), int):
                        self.owned_pids.add(row["pid"])
            except Exception:
                pass

            run_bounded(["claude", "daemon", "stop", "--any"], cwd=self.project, env=self.env, timeout=15.0)

            if self.proc is not None and self.proc.poll() is None:
                try:
                    self.proc.wait(timeout=5.0)
                except subprocess.TimeoutExpired:
                    self.proc.terminate()
                    try:
                        self.proc.wait(timeout=3.0)
                    except subprocess.TimeoutExpired:
                        self.proc.kill()
                        self.proc.wait(timeout=3.0)
            if self.proc is not None:
                if self.proc.stdout:
                    self.proc.stdout.close()
                if self.proc.stderr:
                    self.proc.stderr.close()

            deadline = time.monotonic() + 5.0
            while time.monotonic() < deadline:
                alive = [p for p in self.owned_pids if ps_identity(p) is not None]
                if not alive:
                    break
                time.sleep(0.1)

            for pid in sorted(self.owned_pids):
                info = ps_identity(pid)
                if info is not None and os.path.basename(info["comm"]).startswith(("claude", "caffeinate")):
                    try:
                        os.kill(pid, signal.SIGTERM)
                    except ProcessLookupError:
                        pass

            assert_no_owned_survivors(sorted(self.owned_pids))
            assert not self.sock_dir.exists(), f"disposable sock_dir still exists after teardown: {self.sock_dir}"
            verify_cc_daemon_siblings_untouched(self.siblings_before, self.sock_dir.name)
        except Exception:
            if exc_type is None:
                raise


def wait_bg_agent(
    project: Path,
    env: dict[str, str],
    name: str,
    *,
    state: str | None = None,
    daemon: DisposableBgDaemon | None = None,
) -> dict:
    deadline = time.monotonic() + 15.0
    while time.monotonic() < deadline:
        res = run_bounded(["claude", "agents", "--json", "--all"], cwd=project, env=env, timeout=10.0)
        assert res.returncode == 0, res.stderr
        rows = json.loads(res.stdout)
        matches = [r for r in rows if r.get("name") == name]
        if matches:
            row = matches[0]
            if isinstance(row.get("pid"), int) and daemon is not None:
                daemon.owned_pids.add(row["pid"])
                daemon.track_tree()
            if state is None and row.get("pid") and row.get("sessionId"):
                return row
            if state is not None and row.get("state") == state:
                return row
        time.sleep(0.2)
    raise AssertionError(f"timed out waiting for background agent {name!r} (state={state!r})")


def wait_logs_contain(project: Path, env: dict[str, str], bg_id: str, marker: str, timeout: float = 15.0) -> str:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        res = run_bounded(["claude", "logs", bg_id], cwd=project, env=env, timeout=10.0)
        if res.returncode == 0 and marker in res.stdout:
            return res.stdout
        time.sleep(0.2)
    raise AssertionError(f"timed out waiting for {marker!r} in logs of {bg_id}")


def start_pty_ctty(cmd: list[str], cwd: Path, env: dict[str, str]) -> tuple[subprocess.Popen, int]:
    master, slave = pty.openpty()
    proc = None
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))

        def _preexec() -> None:
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        proc = subprocess.Popen(
            [str(c) for c in cmd],
            cwd=cwd,
            env=env,
            stdin=slave,
            stdout=slave,
            stderr=slave,
            preexec_fn=_preexec,
            close_fds=True,
        )
        os.close(slave)
        slave = -1
        return proc, master
    except BaseException:
        if slave >= 0:
            os.close(slave)
        os.close(master)
        if proc is not None and proc.poll() is None:
            proc.kill()
            proc.wait(timeout=3.0)
        raise


def drain_pty_step(master: int, buf: bytearray) -> bool:
    if not select.select([master], [], [], 0.1)[0]:
        return True
    try:
        chunk = os.read(master, 8192)
    except OSError as exc:
        if exc.errno == errno.EIO:
            return False
        raise
    if not chunk:
        return False
    buf.extend(chunk)
    if b"\x1b[6n" in chunk:
        try:
            os.write(master, b"\x1b[1;1R")
        except OSError:
            pass
    return True


def wait_pty_output(master: int, buf: bytearray, needle: bytes, timeout: float = 15.0) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if needle in buf:
            return True
        if not drain_pty_step(master, buf):
            break
    return needle in buf


def wait_pty_exit(proc: subprocess.Popen, master: int, buf: bytearray, timeout: float = 8.0) -> int:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        rc = proc.poll()
        if rc is not None:
            return rc
        drain_pty_step(master, buf)
    raise AssertionError(f"attached PTY process pid={proc.pid} did not exit within {timeout}s")
