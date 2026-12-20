"""Disposable Claude 2.1.332 macOS PTY integration test for read-only permission mode inspection."""

MEMBERS = ['cli.permissions', 'permission.mode']

import errno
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
from fixture import harnctl


def launch_and_inspect(extra_args=()):
    with tempfile.TemporaryDirectory(prefix="harnctl-perm-") as tmp:
        os.chmod(tmp, 0o700)
        root = Path(tmp).resolve()
        home = root / "home"
        config = root / "config"
        home.mkdir(mode=0o700)
        config.mkdir(mode=0o700)
        sock = root / "i.sock"

        (config / ".claude.json").write_text(
            json.dumps(
                dict(
                    hasCompletedOnboarding=True,
                    theme="dark",
                    lastOnboardingVersion="2.1.332",
                    projects={str(home): dict(hasTrustDialogAccepted=True)},
                )
            )
        )

        env = dict(
            PATH=os.environ["PATH"],
            HOME=str(home),
            TMPDIR=str(home),
            CLAUDE_CONFIG_DIR=str(config),
            ANTHROPIC_AUTH_TOKEN="local-test",
            ANTHROPIC_BASE_URL="http://127.0.0.1:9",
            DISABLE_AUTOUPDATER="1",
            CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
            TERM="xterm-256color",
        )

        def invoke(*args, timeout: float = 10.0) -> subprocess.CompletedProcess:
            return subprocess.run(
                [*harnctl, *args],
                cwd=home,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                timeout=timeout,
                text=True,
            )

        master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
        proc = subprocess.Popen(
            [*harnctl, "cli", "launch", "--inspect-socket", str(sock), *extra_args],
            cwd=home,
            env=env,
            stdin=slave,
            stdout=slave,
            stderr=slave,
            start_new_session=True,
        )
        os.close(slave)

        def drain(duration: float = 0.05) -> None:
            end = time.monotonic() + duration
            while True:
                remaining = end - time.monotonic()
                timeout = max(0.0, min(remaining, 0.05))
                if not select.select([master], [], [], timeout)[0]:
                    if time.monotonic() >= end:
                        break
                    continue
                try:
                    chunk = os.read(master, 8192)
                except OSError as exc:
                    if exc.errno == errno.EIO:
                        break
                    raise
                if not chunk:
                    break

        try:
            deadline = time.monotonic() + 15.0
            last = None
            while time.monotonic() < deadline:
                drain()
                assert proc.poll() is None, "claude exited early"
                last = invoke("runtime", "inspect", "draft", "--socket", str(sock), timeout=5.0)
                if last.returncode == 0:
                    break
            else:
                raise AssertionError(
                    ("timed out waiting for claude TUI", last.stderr if last else None)
                )

            first = invoke("runtime", "inspect", "permission.mode", "--socket", str(sock))
            assert first.returncode == 0, first.stderr
            first_doc = json.loads(first.stdout)

            # Second read confirms inspection is read-only and idempotent
            second = invoke("runtime", "inspect", "permission.mode", "--socket", str(sock))
            assert second.returncode == 0, second.stderr
            second_doc = json.loads(second.stdout)
            assert second_doc["result"] == first_doc["result"], (first_doc, second_doc)

            # Missing --socket fails closed
            missing = invoke("runtime", "inspect", "permission.mode")
            assert missing.returncode != 0

            return first_doc
        finally:
            try:
                os.killpg(proc.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(proc.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                proc.wait(timeout=5)
            os.close(master)


def assert_meta(doc):
    meta = doc["meta"]
    assert meta["harness"] == "claude", meta
    assert meta["capability"] == "permission.mode", meta
    assert meta["implementation"] == "inspector", meta
    assert meta["outcome"] == "observed", meta


def check_capabilities_and_rejections():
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

        caps_proc = invoke("capabilities")
        assert caps_proc.returncode == 0, caps_proc.stderr
        caps = json.loads(caps_proc.stdout)["result"]
        assert caps["version_match"], caps["installed_version"]
        ref = caps["reference"]["cli.permissions"]
        assert (
            ref["implemented"] is True
            and ref["verified"] is True
            and ref["available"] is True
            and ref["command"] == "cli launch"
            and ref["parameter"] == "permission-mode"
        ), ref
        launch_inputs = caps["reference"]["launch"]["contract"]["inputs"]
        mode_input = next(i for i in launch_inputs if i["name"] == "permission-mode")
        assert "bypassPermissions" not in mode_input["choices"], mode_input
        assert caps["reference"]["cli.permissions.bypass"]["implemented"] is False
        assert caps["reference"]["cli.permissions.enable-bypass"]["implemented"] is False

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
    check_capabilities_and_rejections()

    default_doc = launch_and_inspect()
    assert_meta(default_doc)
    res = default_doc["result"]
    assert res["mode"] in ("default", "auto", "manual"), res
    assert res["mode_known"] is True, res
    assert res["mode_status"] == "known", res
    assert res["bypass_available"] is False, res
    assert res["pending_approval_prompt"] is False, res
    assert res["pending_sandbox_request"] is False, res
    assert res["turn_active"] is False, res
    assert res["overlay_active"] is False, res
    assert isinstance(res["rule_counts"]["allow"], int), res
    assert isinstance(res["rule_counts"]["deny"], int), res
    assert isinstance(res["rule_counts"]["ask"], int), res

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
