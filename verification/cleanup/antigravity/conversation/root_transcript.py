"""Check disposable ACP child and project isolation for root conversation transcript."""
MEMBERS = ["session.transcript"]

import json
from pathlib import Path
import signal
import subprocess
import sys
import tempfile

from verification.fixtures.antigravity.context_fixture import child, wait_for_exit
from verification.fixtures.filesystem_fixture import snapshot
from verification.fixtures.antigravity.loopback_fixture import HoldableGeminiServer, init_dummy_auth, isolated_env

binary = Path(sys.argv[1]).resolve()
cli = [binary, "antigravity", f"--trace={Path(sys.argv[2]).resolve()}"]
setup_cli = [binary, "antigravity"]

with tempfile.TemporaryDirectory() as work, HoldableGeminiServer() as srv:
    root = Path(work).resolve()
    home, tmp, project, other = root / "home", root / "tmp", root / "project", root / "other"
    for d in (home, tmp, project, other):
        d.mkdir()
    (project / "marker.txt").write_text("untouched\n", encoding="utf-8")
    (other / "marker.txt").write_text("untouched\n", encoding="utf-8")
    env = isolated_env(home, tmp, base_url=srv.url)
    init_dummy_auth(env, home)

    sid = json.loads(subprocess.check_output(
        [*setup_cli, "acp", "turn", "start", "--project", project, "--text", "ROOT_CLEANUP_MARKER"],
        env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=30,
    ))["result"]["session_id"]

    before_project, before_other = snapshot(project), snapshot(other)

    for sig in (signal.SIGTERM, signal.SIGKILL, None):
        pid = None
        with subprocess.Popen(
            [*cli, "conversation", "transcript", "--project", project, "--session", sid],
            env=env, cwd=root, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        ) as proc:
            try:
                pid = child(proc, " acp")
                if sig:
                    proc.send_signal(sig)
                out, err = proc.communicate(timeout=40)
                assert proc.returncode == (-sig if sig else 0), err
                if not sig:
                    result = json.loads(out)["result"]
                    assert result["project"] == str(project) and result["session"] == sid
                    assert result["steps"]
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)
        if pid is not None:
            wait_for_exit(pid)
        assert not list(tmp.glob("harnctl-*"))
        assert snapshot(project) == before_project and snapshot(other) == before_other

    # Unrelated project must fail closed without stdout disclosure or project residue.
    res = subprocess.run(
        [*setup_cli, "conversation", "transcript", "--project", other, "--session", sid],
        env=env, cwd=root, stdin=subprocess.DEVNULL, capture_output=True, timeout=30,
    )
    assert res.returncode != 0 and not res.stdout
    assert not list(tmp.glob("harnctl-*"))
    assert snapshot(project) == before_project and snapshot(other) == before_other
