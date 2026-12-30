"""Read-only daemon status, background-terminals, queue, and thread settings reads leave state unchanged."""

MEMBERS = [
    "protocol.turn.status",
    "session.thread.background_terminals.list",
    "session.thread.queue.list",
    "session.thread.resume",
]

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from verification.fixtures.codex.codex_fixture import CodexFixture
from verification.fixtures.codex.daemon_fixture import running_daemon
from verification.fixtures.filesystem_fixture import snapshot

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None
cli = [str(binary), "codex", *([f"--trace={trace_arg}"] if trace_arg is not None else [])]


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


with CodexFixture() as fx, tempfile.TemporaryDirectory() as caller_tmp:
    caller_root = Path(caller_tmp).resolve()
    caller_home = caller_root / "home"
    caller_codex = caller_root / "codex_home"
    caller_tmpdir = caller_root / "tmp"
    caller_home.mkdir()
    caller_codex.mkdir()
    caller_tmpdir.mkdir()
    caller_env = dict(
        PATH=os.environ["PATH"],
        HOME=str(caller_home),
        CODEX_HOME=str(caller_codex),
        TMPDIR=str(caller_tmpdir),
        NO_COLOR="1",
    )
    def caller_norm(watch_root: Path, tmpdir: Path) -> dict:
        rel_tmp = tmpdir.relative_to(watch_root)
        return {
            p: (e[0], e[1], None, e[3]) if p == rel_tmp else e
            for p, e in snapshot(watch_root).items()
        }

    caller_before = caller_norm(caller_root, caller_tmpdir)

    with (fx.codex_home / "config.toml").open("a", encoding="utf-8") as cfg:
        cfg.write(f'\n[projects.{json.dumps(str(fx.project))}]\ntrust_level = "trusted"\n')
    (fx.project / "keep.txt").write_text("untouched\n", encoding="utf-8")
    cfg_before = (fx.codex_home / "config.toml").read_bytes()
    proj_before = snapshot(fx.project)

    with running_daemon(fx) as daemon:
        tid = daemon.thread()
        peer = daemon.thread()
        daemon.turn(tid, "seed turn")
        loaded_before = daemon.client.call("thread/loaded/list", {})["data"]

        # 1. protocol.turn.status
        status_1 = run_cli(
            ["app-server", "turn", "status", "--socket", str(daemon.socket), "--thread", tid],
            env=caller_env,
            cwd=fx.project,
        )
        assert status_1["meta"]["binding"] == "protocol.turn.status"
        assert status_1["result"]["thread_id"] == tid
        assert status_1["result"]["loaded"] is True
        assert status_1["result"]["active_turn"] is None
        assert status_1["result"]["latest_turn"]["status"] == "completed"

        # 2. session.thread.background_terminals.list
        bg_1 = run_cli(
            ["app-server", "session", "background-terminals", "list", "--socket", str(daemon.socket), "--thread", tid],
            env=caller_env,
            cwd=fx.project,
        )
        assert bg_1["meta"]["binding"] == "session.thread.background_terminals.list"
        assert bg_1["result"]["thread_id"] == tid
        assert bg_1["result"]["terminals"] == []

        # 3. session.thread.queue.list
        queue_1 = run_cli(
            ["app-server", "session", "queue", "list", "--socket", str(daemon.socket), "--thread", tid],
            env=caller_env,
            cwd=fx.project,
        )
        assert queue_1["meta"]["binding"] == "session.thread.queue.list"
        assert queue_1["result"]["thread_id"] == tid
        assert queue_1["result"]["data"] == []

        # 4. session.thread.resume (temporary subscription + immediate unsubscribe)
        settings_1 = run_cli(
            ["app-server", "thread", "settings", "--socket", str(daemon.socket), "--thread", tid],
            env=caller_env,
            cwd=fx.project,
        )
        assert settings_1["meta"]["binding"] == "session.thread.resume"
        assert settings_1["result"]["thread_id"] == tid
        assert settings_1["result"]["model"] == fx.model
        assert settings_1["result"]["subscription"]["unsubscribed"] is True

        # Repeat reads + missing socket / unloaded thread failures + repeat after failure.
        assert run_cli(
            ["app-server", "turn", "status", "--socket", str(daemon.socket), "--thread", tid],
            env=caller_env,
            cwd=fx.project,
        )["result"] == status_1["result"]
        assert run_cli(
            ["app-server", "session", "background-terminals", "list", "--socket", str(daemon.socket), "--thread", tid],
            env=caller_env,
            cwd=fx.project,
        )["result"] == bg_1["result"]
        assert run_cli(
            ["app-server", "session", "queue", "list", "--socket", str(daemon.socket), "--thread", tid],
            env=caller_env,
            cwd=fx.project,
        )["result"] == queue_1["result"]
        assert run_cli(
            ["app-server", "thread", "settings", "--socket", str(daemon.socket), "--thread", tid],
            env=caller_env,
            cwd=fx.project,
        )["result"] == settings_1["result"]

        missing_sock = caller_root / "missing.sock"
        run_cli(
            ["app-server", "turn", "status", "--socket", str(missing_sock), "--thread", tid],
            env=caller_env,
            cwd=fx.project,
            fail=True,
        )
        assert not missing_sock.exists() and not missing_sock.is_symlink()
        run_cli(
            [
                "app-server",
                "session",
                "queue",
                "list",
                "--socket",
                str(daemon.socket),
                "--thread",
                "01950000-0000-7000-8000-000000000099",
            ],
            env=caller_env,
            cwd=fx.project,
            fail=True,
        )

        # Loaded threads, peer/target thread usability, caller root, project, and config remain untouched.
        assert daemon.client.call("thread/loaded/list", {})["data"] == loaded_before
        assert "peer-ok" in daemon.turn(peer, "peer-ok") or "local-ok" in daemon.turn(peer, "peer-ok")
        assert "tid-ok" in daemon.turn(tid, "tid-ok") or "local-ok" in daemon.turn(tid, "tid-ok")
        assert caller_norm(caller_root, caller_tmpdir) == caller_before
        assert list(caller_tmpdir.iterdir()) == []
        assert snapshot(fx.project) == proj_before
        assert (fx.codex_home / "config.toml").read_bytes() == cfg_before
