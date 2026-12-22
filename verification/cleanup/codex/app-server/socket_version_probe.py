"""Verify daemon socket reads leave no CLI version-probe residue across nested and sibling CODEX_HOME/TMPDIR layouts."""
MEMBERS = ["session.thread.loaded.list"]

import os
from pathlib import Path
import tempfile

from verification.fixtures.codex.codex_fixture import CodexFixture
from verification.fixtures.codex.daemon_fixture import running_daemon
from verification.fixtures.filesystem_fixture import snapshot
from verification.fixtures.codex.version_probe_fixture import LAYOUTS, cli_targets, invoke_checked, setup_layout

REVISION = os.environ["HARNCTL_TARGET_REVISION"]
binary, trace = cli_targets()

with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    with CodexFixture() as fx:
        with (fx.codex_home / "config.toml").open("a", encoding="utf-8") as cfg:
            cfg.write(f'\n[projects."{fx.project}"]\ntrust_level = "trusted"\n')
        with running_daemon(fx) as daemon:
            tid = daemon.thread()
            for layout in LAYOUTS:
                base, codex_home, _tmpdir, _proj, env = setup_layout(root, layout)
                before = snapshot(base)
                args = ["app-server", "session", "loaded", "--socket", str(daemon.socket)]

                # Fresh and repeated successful socket reads.
                for _ in range(2):
                    payload = invoke_checked(
                        binary, trace, args, env=env, cwd=fx.project, watch_root=base, before=before, layout=layout
                    )
                    result = payload["result"]
                    assert result["threads"] == [tid], result
                    assert result["daemon"]["version"] == REVISION, result

                # Failing socket probe must not leave residue either.
                invoke_checked(
                    binary, trace, ["app-server", "session", "loaded", "--socket", str(base / "missing.sock")],
                    env=env, cwd=fx.project, watch_root=base, before=before, layout=layout, fail=True,
                )

                # Repeat after failure.
                final = invoke_checked(
                    binary, trace, args, env=env, cwd=fx.project, watch_root=base, before=before, layout=layout
                )
                assert final["result"]["threads"] == [tid], final
                assert not (codex_home / "tmp").exists()
