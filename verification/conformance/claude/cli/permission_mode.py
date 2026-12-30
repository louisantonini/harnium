"""Disposable Claude macOS PTY integration test for launch permission modes."""
from verification.contracts import contracts

MEMBERS = ['permissions']

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
from verification.fixtures.claude.fixture import harnctl
from verification.fixtures.claude.launch_fixture import prepare_workspace, run_session
from verification.fixtures.claude.pty_fixture import LoopbackMessagesServer


def check_bindings_and_rejections():
    with tempfile.TemporaryDirectory(prefix="harnctl-perm-cli-") as tmp:
        os.chmod(tmp, 0o700)
        root = Path(tmp).resolve()
        home = root / "home"
        config = root / "config"
        home.mkdir(mode=0o700)
        config.mkdir(mode=0o700)
        env = dict(
            PATH=os.environ["PATH"],
            HOME=str(home),
            TMPDIR=str(home),
            CLAUDE_CONFIG_DIR=str(config),
            ANTHROPIC_AUTH_TOKEN="local-test",
            ANTHROPIC_BASE_URL="http://127.0.0.1:9",
            DISABLE_AUTOUPDATER="1",
            CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
        )

        def invoke(*args):
            return subprocess.run(
                [*harnctl, *args],
                cwd=home,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                timeout=10.0,
                text=True,
            )

        caps = contracts("claude")

        ref = caps["interfaces"]["cli"]["permissions"]
        assert ref['command'] == 'cli launch' and ref['parameter'] == 'permission-mode'
        launch_inputs = caps["interfaces"]["cli"]["launch"]["contract"]["inputs"]
        mode_input = next(i for i in launch_inputs if i["name"] == "permission-mode")
        assert "bypassPermissions" not in mode_input["choices"], mode_input
        assert "permissions.bypass" not in caps["interfaces"]["cli"]
        assert "permissions.enable-bypass" not in caps["interfaces"]["cli"]

        for bad in (
            ("--permission-mode", "bypassPermissions"),
            ("--permission-mode", "bogus"),
            ("--permission-mode", "plan", "--permission-mode", "acceptEdits"),
            ("--permission-mode", "plan", "--", "--permission-mode", "acceptEdits"),
            ("--permission-mode", "plan", "--", "--permission-mode=acceptEdits"),
            ("--permission-mode", "plan", "--", "--dangerously-skip-permissions"),
            ("--permission-mode", "plan", "--", "--allow-dangerously-skip-permissions"),
            ("--tools", "Read", "--permission-mode", "acceptEdits"),
            ("--disallowed-tools", "Bash", "--permission-mode", "auto"),
        ):
            res = invoke("cli", "launch", *bad)
            assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stderr)


def main():
    check_bindings_and_rejections()

    for mode in ("plan", "acceptEdits", "dontAsk"):
        with tempfile.TemporaryDirectory(dir="/tmp") as tmp, LoopbackMessagesServer() as server:
            # Read Claude's effective mode from a native hook on the first turn.
            settings = {"hooks": {"UserPromptSubmit": [{"hooks": [
                {"type": "command", "command": "cat >mode.json"}
            ]}]}}
            ws = prepare_workspace(Path(tmp).resolve(), server, "project-rule", settings)
            cmd = [*harnctl, "cli", "launch", "--permission-mode", mode]
            run_session(cmd, ws=ws, srv=server, prompt="lifetime-hold-turn", marker="project-rule")
            event = json.loads((ws["project"] / "mode.json").read_text())
            assert event["permission_mode"] == mode, event


if __name__ == "__main__":
    main()
