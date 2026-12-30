"""Verify process thread writer leaves no CLI version-probe residue across nested and sibling CODEX_HOME/TMPDIR layouts."""
MEMBERS = ["thread.writer.owner"]

from pathlib import Path
import subprocess
import tempfile
import threading

from verification.fixtures.codex.codex_fixture import CodexFixture, text_response
from verification.fixtures.filesystem_fixture import snapshot
from verification.fixtures.codex.version_probe_fixture import LAYOUTS, cli_targets, invoke_checked, setup_layout

binary, trace = cli_targets()

with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    started = threading.Event()
    release = threading.Event()

    def respond(_):
        started.set()
        assert release.wait(25), "writer probe timed out waiting for release"
        return text_response("writer-probe-ok")

    with CodexFixture(responder=respond) as fx:
        missing_tid = "019d0000-0000-7000-8000-000000000001"
        proc = subprocess.Popen(
            ["codex", "exec", "--strict-config", "--skip-git-repo-check", "--json", "writer-probe"],
            cwd=fx.project,
            env=fx.env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        try:
            deadline_ok = started.wait(15)
            assert deadline_ok, f"writer did not reach local endpoint (rc={proc.poll()})"
            lock_path, = (fx.codex_home / "thread-writer-locks").glob("????????-????-????-????-????????????.lock")
            active_tid = lock_path.stem

            for layout in LAYOUTS:
                base, codex_home, _tmpdir, _proj, env = setup_layout(root / "active", layout)
                before = snapshot(base)
                absent = invoke_checked(
                    binary, trace,
                    ["process", "thread", "writer", "--codex-home", str(fx.codex_home), "--thread", missing_tid],
                    env=env, cwd=fx.project, watch_root=base, before=before, layout=layout,
                )
                assert absent["result"]["exists"] is False and absent["result"]["holder_pids"] == []

                for _ in range(2):
                    held = invoke_checked(
                        binary, trace,
                        ["process", "thread", "writer", "--codex-home", str(fx.codex_home), "--thread", active_tid],
                        env=env, cwd=fx.project, watch_root=base, before=before, layout=layout,
                    )
                    assert held["result"]["exists"] is True
                    assert held["result"]["holder_pids"] == [proc.pid], held
                assert not (codex_home / "tmp").exists()
        finally:
            release.set()
            try:
                _out, err = proc.communicate(timeout=15)
            except subprocess.TimeoutExpired:
                proc.kill()
                _out, err = proc.communicate(timeout=5)
                raise AssertionError("owned codex writer did not exit cleanly")
            if proc.returncode != 0:
                raise AssertionError(f"owned codex writer failed: {proc.returncode} {err}")

        for layout in LAYOUTS:
            base, codex_home, _tmpdir, _proj, env = setup_layout(root / "released", layout)
            before = snapshot(base)
            for _ in range(2):
                after_exit = invoke_checked(
                    binary, trace,
                    ["process", "thread", "writer", "--codex-home", str(fx.codex_home), "--thread", active_tid],
                    env=env, cwd=fx.project, watch_root=base, before=before, layout=layout,
                )
                assert after_exit["result"]["holder_pids"] == []
            assert not (codex_home / "tmp").exists()
