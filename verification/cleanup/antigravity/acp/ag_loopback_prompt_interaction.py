"""Check disposable ACP child, abrupt signal exit, workspace isolation, and cleanup for permission_prompt and elicitation.question."""

MEMBERS = ["acp.permission.prompt", "acp.elicitation.question"]

import json
from pathlib import Path
import select
import signal
import subprocess
import sys
import tempfile

from verification.fixtures.filesystem_fixture import snapshot
from verification.fixtures.antigravity.loopback_fixture import (
    HoldableGeminiServer,
    init_dummy_auth,
    isolated_env,
    seed_gemini_cli_home,
    wait_child,
    wait_for_exit,
)

cli = [Path(sys.argv[1]).resolve(), "antigravity", f"--trace={Path(sys.argv[2]).resolve()}"]

with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    home = root / "home"
    proj = root / "project"
    proj.mkdir()
    seed_gemini_cli_home(home)

    with HoldableGeminiServer("CLEANUP_OK") as srv:
        env = isolated_env(home, root, base_url=srv.url)
        init_dummy_auth(env, home)
        before = snapshot(proj)

        for subcmd in (["acp", "permission", "prompt"], ["acp", "question", "prompt"]):
            # 1. Normal completion
            res = subprocess.run(
                [*cli, *subcmd, "--project", str(proj), "--timeout-ms", "5000", "--text", "hello"],
                cwd=root,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=30,
                check=True,
            )
            lines = [json.loads(l) for l in res.stdout.splitlines() if l.strip()]
            assert len(lines) == 1 and lines[0]["event"] == "turn_completed"
            assert snapshot(proj) == before
            assert not list(root.glob("harnctl-acp-*"))

            # 2. Abrupt SIGTERM / SIGKILL while in flight
            srv.hold = True
            for sig in (signal.SIGTERM, signal.SIGKILL):
                srv.entered.clear()
                srv.release.clear()
                with subprocess.Popen(
                    [*cli, *subcmd, "--project", str(proj), "--timeout-ms", "5000", "--text", "hold"],
                    cwd=root,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                ) as proc:
                    try:
                        pid = wait_child(proc, " acp")
                        assert srv.entered.wait(timeout=20)
                        proc.send_signal(sig)
                        out, err = proc.communicate(timeout=20)
                        assert proc.returncode == -sig, err
                    finally:
                        srv.release.set()
                        if proc.poll() is None:
                            proc.kill()
                wait_for_exit(pid)
                assert snapshot(proj) == before
                assert not list(root.glob("harnctl-acp-*"))
            srv.hold = False

print("AGY loopback cleanup verified for acp.permission.prompt and acp.elicitation.question.")
