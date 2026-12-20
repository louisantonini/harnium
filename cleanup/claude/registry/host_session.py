"""Read-only registry discovery and peer-features inspection leave no residue."""

MEMBERS = [
    "session.discover",
    "session.peer.features",
]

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
            if not os.read(master, 8192):
                break
        except OSError:
            break


def _stop_pty(proc: subprocess.Popen | None, master: int, sig: int = signal.SIGTERM) -> None:
    try:
        if proc is not None and proc.poll() is None:
            try:
                os.killpg(proc.pid, sig)
            except ProcessLookupError:
                pass
            try:
                proc.wait(timeout=4.0)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(proc.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                proc.wait(timeout=3.0)
    finally:
        if master != -1:
            try:
                os.close(master)
            except OSError:
                pass


def _wait_idle_session(config: Path, project: Path, env: dict[str, str], proc: subprocess.Popen, master: int) -> dict:
    deadline = time.monotonic() + 15.0
    while time.monotonic() < deadline:
        _drain_pty(master, 0.05)
        assert proc.poll() is None, f"interactive claude pid={proc.pid} exited early ({proc.returncode})"
        res = run_bounded([*CLI, "registry", "session", "discover", "--project", str(project)], cwd=project, env=env, timeout=10.0)
        assert res.returncode == 0, res.stderr
        sessions = json.loads(res.stdout)["result"]["sessions"]
        match = next((s for s in sessions if s["pid"] == proc.pid), None)
        if match and match["status"] == "idle" and (config / "sessions" / f"{proc.pid}.json").exists():
            return match
    raise AssertionError(f"timed out waiting for idle session pid={proc.pid}")


def main() -> None:
    install_deadline(120)

    # 1. Empty home/project discovery and fail-closed peer-features leave zero residue.
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-cu-reg-empty-") as tmp:
        root = Path(tmp).resolve()
        project = root / "project"
        project.mkdir()
        (project / "marker.txt").write_text("keep-unchanged\n", encoding="utf-8")
        home = root / "home"
        home.mkdir()
        env = {
            "PATH": os.environ["PATH"],
            "HOME": str(home),
            "XDG_CONFIG_HOME": str(home),
            "XDG_CACHE_HOME": str(home),
        }

        res = run_bounded([*CLI, "registry", "session", "discover", "--project", str(project)], cwd=project, env=env, timeout=10.0)
        assert res.returncode == 0, res.stderr
        data = json.loads(res.stdout)
        assert isinstance(data["result"], dict) and data["result"]["sessions"] == []

        for bad_args in (
            [],
            ["--instance"],
            ["--instance", ""],
            ["--instance", "nonexistent-instance"],
            ["--instance=nonexistent-instance", "--bogus"],
        ):
            fail_peer = run_bounded([*CLI, "registry", "session", "peer-features", *bad_args], cwd=project, env=env, timeout=10.0)
            assert fail_peer.returncode != 0 and not fail_peer.stdout, (bad_args, fail_peer.returncode, fail_peer.stdout)

        res2 = run_bounded([*CLI, "registry", "session", "discover", "--project", str(project)], cwd=project, env=env, timeout=10.0)
        assert res2.returncode == 0, res2.stderr
        assert json.loads(res2.stdout)["result"] == data["result"]
        assert sorted(p.name for p in home.iterdir()) == []
        assert sorted(p.name for p in project.iterdir()) == ["marker.txt"]
        assert (project / "marker.txt").read_text(encoding="utf-8") == "keep-unchanged\n"

    # 2. Live interactive sessions (target + sibling) under isolated loopback: positive peer-features,
    #    zero tool-added residue, sibling preservation, and fail-closed post-exit behavior.
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-cu-reg-live-") as tmp, LoopbackEndpoint() as srv:
        os.chmod(tmp, 0o700)
        root = Path(tmp).resolve()
        home = root / "home"
        config = root / ".claude"
        proj_a = root / "proj-a"
        proj_b = root / "proj-b"
        tmpdir = root / "tmp"
        for d in (home, config, proj_a, proj_b, tmpdir):
            d.mkdir(mode=0o700, exist_ok=True)
        (proj_a / "a.txt").write_text("alpha\n", encoding="utf-8")
        (proj_b / "b.txt").write_text("beta\n", encoding="utf-8")

        caps = json.loads(run_bounded([*CLI, "bindings"], cwd=root, env={"PATH": os.environ["PATH"]}, timeout=10.0).stdout)["result"]
        (config / ".claude.json").write_text(
            json.dumps(
                {
                    "hasCompletedOnboarding": True,
                    "theme": "dark",
                    "lastOnboardingVersion": caps["installed_version"],
                    "projects": {
                        str(proj_a): {"hasTrustDialogAccepted": True},
                        str(proj_b): {"hasTrustDialogAccepted": True},
                    },
                }
            ),
            encoding="utf-8",
        )

        env = build_env(home, config, tmpdir, srv.port)
        env["TERM"] = "xterm-256color"

        proc_a = proc_b = None
        master_a = master_b = -1
        try:
            proc_a, master_a = _start_pty(["claude"], proj_a, env)
            proc_b, master_b = _start_pty(["claude"], proj_b, env)

            row_a = _wait_idle_session(config, proj_a, env, proc_a, master_a)
            row_b = _wait_idle_session(config, proj_b, env, proc_b, master_b)

            rec_a = json.loads((config / "sessions" / f"{proc_a.pid}.json").read_text(encoding="utf-8"))
            rec_b = json.loads((config / "sessions" / f"{proc_b.pid}.json").read_text(encoding="utf-8"))
            assert rec_a["peerProtocol"] == 1 and "notify_idle" in rec_a["peerFeatures"], rec_a
            assert rec_b["peerProtocol"] == 1 and "notify_idle" in rec_b["peerFeatures"], rec_b

            # Snapshot before read-only peer-features calls; harnctl must leave projects, home, and registry files untouched.
            proj_a_before = snapshot(proj_a)
            proj_b_before = snapshot(proj_b)
            home_before = snapshot(home)
            sessions_before = snapshot(config / "sessions")

            for row, rec, flag_args in (
                (row_a, rec_a, ["--instance", row_a["id"]]),
                (row_b, rec_b, [f"--instance={row_b['id']}"]),
            ):
                out = run_bounded([*CLI, "registry", "session", "peer-features", *flag_args], cwd=root, env=env, timeout=10.0)
                assert out.returncode == 0 and out.stderr == "", (flag_args, out.returncode, out.stderr)
                doc = json.loads(out.stdout)
                assert doc["meta"] == {
                    "harness": "claude",
                    "namespace": "registry",
                    "binding": "session.peer.features",
                    "implementation": "sessions-registry",
                    "outcome": "observed",
                }, doc["meta"]
                assert doc["result"] == {
                    "id": row["id"],
                    "kind": "interactive",
                    "protocol": rec["peerProtocol"],
                    "features": rec["peerFeatures"],
                    "redacted": False,
                    "omitted_feature_indices": [],
                }, doc["result"]
                for forbidden in ("messagingSocketPath", "peerToken", "procStart", "pidDomain", "/tmp/cc-socks/"):
                    assert forbidden not in out.stdout, (forbidden, out.stdout)

                repeat = run_bounded([*CLI, "registry", "session", "peer-features", *flag_args], cwd=root, env=env, timeout=10.0)
                assert repeat.returncode == 0 and json.loads(repeat.stdout)["result"] == doc["result"]

            # Fail closed while live sessions exist.
            bad_live = run_bounded([*CLI, "registry", "session", "peer-features", "--instance", "interactive:0:missing"], cwd=root, env=env, timeout=10.0)
            assert bad_live.returncode != 0 and not bad_live.stdout

            assert snapshot(proj_a) == proj_a_before
            assert snapshot(proj_b) == proj_b_before
            assert snapshot(home) == home_before
            assert snapshot(config / "sessions") == sessions_before

            # Both live sessions remain healthy and discoverable after peer-features reads.
            assert proc_a.poll() is None and proc_b.poll() is None
            assert len(json.loads(run_bounded([*CLI, "registry", "session", "discover", "--project", str(proj_a)], cwd=proj_a, env=env).stdout)["result"]["sessions"]) == 1
            assert len(json.loads(run_bounded([*CLI, "registry", "session", "discover", "--project", str(proj_b)], cwd=proj_b, env=env).stdout)["result"]["sessions"]) == 1

            # Stop proc_a via SIGTERM and proc_b via SIGKILL; peer-features must fail closed on exited/stale instances.
            _stop_pty(proc_a, master_a, signal.SIGTERM)
            master_a = -1
            _stop_pty(proc_b, master_b, signal.SIGKILL)
            master_b = -1

            snap_post_exit = snapshot(root)
            for dead_id in (row_a["id"], row_b["id"]):
                stale = run_bounded([*CLI, "registry", "session", "peer-features", "--instance", dead_id], cwd=root, env=env, timeout=10.0)
                assert stale.returncode != 0 and not stale.stdout, (dead_id, stale.returncode, stale.stdout)
            assert snapshot(root) == snap_post_exit

            for pdir in (proj_a, proj_b):
                disc = run_bounded([*CLI, "registry", "session", "discover", "--project", str(pdir)], cwd=pdir, env=env, timeout=10.0)
                assert disc.returncode == 0 and json.loads(disc.stdout)["result"]["sessions"] == []
            assert all(req == ("CONNECT", "downloads.claude.ai:443") for req in srv.blocked_reqs), (
                f"unexpected blocked requests: {srv.blocked_reqs}"
            )
            assert not srv.messages_reqs, f"unexpected messages requests: {srv.messages_reqs}"
        finally:
            _stop_pty(proc_a, master_a, signal.SIGKILL)
            _stop_pty(proc_b, master_b, signal.SIGKILL)


if __name__ == "__main__":
    main()
