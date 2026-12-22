"""Verify process instance list leaves no CLI version-probe residue across nested and sibling CODEX_HOME/TMPDIR layouts."""
MEMBERS = ["instance.process.list"]

from pathlib import Path
import tempfile

from verification.fixtures.codex.codex_fixture import CodexFixture
from verification.fixtures.codex.daemon_fixture import running_daemon
from verification.fixtures.filesystem_fixture import snapshot
from verification.fixtures.codex.version_probe_fixture import LAYOUTS, cli_targets, invoke_checked, setup_layout

binary, trace = cli_targets()

with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    with CodexFixture() as fx:
        with (fx.codex_home / "config.toml").open("a", encoding="utf-8") as cfg:
            cfg.write(f'\n[projects."{fx.project}"]\ntrust_level = "trusted"\n')
        with running_daemon(fx) as daemon:
            daemon_pid = None
            for layout in LAYOUTS:
                base, codex_home, _tmpdir, _proj, env = setup_layout(root, layout)
                before = snapshot(base)
                for args in (
                    ["process", "instance", "list", "--project", str(fx.project)],
                    ["process", "instance", "list", "--socket", str(daemon.socket)],
                    ["process", "instance", "list", "--project", str(fx.project)],
                ):
                    payload = invoke_checked(
                        binary, trace, args, env=env, cwd=fx.project, watch_root=base, before=before, layout=layout
                    )
                    rows = payload["result"]["instances"]
                    assert len(rows) == 1, rows
                    row = rows[0]
                    assert row["kind"] == "daemon", row
                    assert row["attachable"] is True, row
                    assert Path(row["project"]).resolve() == fx.project.resolve(), row
                    assert Path(row["socket"]).resolve() == daemon.socket.resolve(), row
                    daemon_pid = row["pid"]

                pid_payload = invoke_checked(
                    binary,
                    trace,
                    ["process", "instance", "list", "--pid", str(daemon_pid)],
                    env=env,
                    cwd=fx.project,
                    watch_root=base,
                    before=before,
                    layout=layout,
                )
                pid_rows = pid_payload["result"]["instances"]
                assert len(pid_rows) == 1 and pid_rows[0]["pid"] == daemon_pid, pid_rows
                assert pid_rows[0]["attachable"] is True, pid_rows
                assert Path(pid_rows[0]["socket"]).resolve() == daemon.socket.resolve(), pid_rows

                invoke_checked(
                    binary,
                    trace,
                    ["process", "instance", "list", "--pid", "0"],
                    env=env,
                    cwd=fx.project,
                    watch_root=base,
                    before=before,
                    layout=layout,
                    fail=True,
                )
                assert not (codex_home / "tmp").exists()
