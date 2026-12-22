"""Disposable Claude macOS PTY integration test for read-only permission mode inspection."""

MEMBERS = ['cli.permissions']

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
from verification.fixtures.claude.fixture import harnctl
from verification.fixtures.claude.permission_mode_fixture import assert_meta, launch_and_inspect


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

        caps_proc = invoke("bindings")
        assert caps_proc.returncode == 0, caps_proc.stderr
        caps = json.loads(caps_proc.stdout)["result"]
        assert caps["version_match"], caps["installed_version"]
        ref = caps["interfaces"]["cli"]["cli.permissions"]
        assert (
            ref["implemented"] is True
            and ref["available"] is True
            and ref["command"] == "cli launch"
            and ref["parameter"] == "permission-mode"
        ), ref
        launch_inputs = caps["interfaces"]["cli"]["launch"]["contract"]["inputs"]
        mode_input = next(i for i in launch_inputs if i["name"] == "permission-mode")
        assert "bypassPermissions" not in mode_input["choices"], mode_input
        assert "cli.permissions.bypass" not in caps["interfaces"]["cli"]
        assert "cli.permissions.enable-bypass" not in caps["interfaces"]["cli"]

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

    plan_doc = launch_and_inspect(["--permission-mode", "plan"])
    assert_meta(plan_doc)
    plan = plan_doc["result"]
    assert plan["mode"] == "plan", plan
    assert plan["mode_known"] is True, plan
    assert plan["mode_status"] == "known", plan
    assert plan["pre_plan_mode"] == "default", plan
    assert plan["bypass_available"] is False, plan

    edits_doc = launch_and_inspect(["--permission-mode", "acceptEdits"])
    assert_meta(edits_doc)
    edits = edits_doc["result"]
    assert edits["mode"] == "acceptEdits", edits
    assert edits["mode_known"] is True, edits
    assert edits["mode_status"] == "known", edits
    assert edits["bypass_available"] is False, edits

    dont_ask_doc = launch_and_inspect(["--permission-mode", "dontAsk"])
    assert_meta(dont_ask_doc)
    dont_ask = dont_ask_doc["result"]
    assert dont_ask["mode"] == "dontAsk", dont_ask
    assert dont_ask["mode_known"] is True, dont_ask
    assert dont_ask["mode_status"] == "known", dont_ask
    assert dont_ask["bypass_available"] is False, dont_ask

    print("ok: claude_permission_mode")


if __name__ == "__main__":
    main()
