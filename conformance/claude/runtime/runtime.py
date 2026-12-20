"""Disposable Claude macOS PTY integration test for read-only model choices and effort inspection."""

MEMBERS = ['effort', 'model.choices']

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

REVISION = os.environ["HARNCTL_TARGET_REVISION"]


def launch_and_inspect(extra_args=(), extra_env=None, settings=None, check_bindings=False):
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-rt-") as tmp:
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
                    lastOnboardingVersion=REVISION,
                    projects={str(home): dict(hasTrustDialogAccepted=True)},
                )
            )
        )
        if settings is not None:
            (config / "settings.json").write_text(json.dumps(settings))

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
        if extra_env:
            env.update(extra_env)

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

            if check_bindings:
                caps = json.loads(
                    invoke("bindings", "--socket", str(sock), timeout=20.0).stdout
                )["result"]
                assert caps["interfaces"]["runtime"]["model.choices"]["available"] is True
                assert caps["interfaces"]["runtime"]["effort"]["available"] is True

                # Mismatched --instance must fail closed for both operations
                sessions_dir = config / "sessions"
                sessions_dir.mkdir(exist_ok=True)
                fake_pid = proc.pid + 99999
                (sessions_dir / f"{fake_pid}.json").write_text(
                    json.dumps(
                        dict(
                            pid=fake_pid,
                            sessionId="wrong-instance-id",
                            cwd=str(home),
                            startedAt=int(time.time() * 1000),
                            kind="interactive",
                        )
                    )
                )
                for cap in ("model.choices", "effort"):
                    mismatch = invoke(
                        "runtime",
                        "inspect",
                        cap,
                        "--socket",
                        str(sock),
                        "--instance",
                        "wrong-instance-id",
                    )
                    assert mismatch.returncode != 0, (cap, mismatch.stdout, mismatch.stderr)
                    missing = invoke("runtime", "inspect", cap)
                    assert missing.returncode != 0, cap

            choices1 = invoke("runtime", "inspect", "model.choices", "--socket", str(sock))
            assert choices1.returncode == 0, choices1.stderr
            choices1_doc = json.loads(choices1.stdout)
            choices2 = invoke("runtime", "inspect", "model.choices", "--socket", str(sock))
            assert choices2.returncode == 0, choices2.stderr
            assert json.loads(choices2.stdout)["result"] == choices1_doc["result"]

            effort1 = invoke("runtime", "inspect", "effort", "--socket", str(sock))
            assert effort1.returncode == 0, effort1.stderr
            effort1_doc = json.loads(effort1.stdout)
            effort2 = invoke("runtime", "inspect", "effort", "--socket", str(sock))
            assert effort2.returncode == 0, effort2.stderr
            assert json.loads(effort2.stdout)["result"] == effort1_doc["result"]

            return choices1_doc, effort1_doc
        finally:
            try:
                os.killpg(proc.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(proc.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                proc.wait(timeout=5)
            os.close(master)


def assert_meta(doc, binding):
    meta = doc["meta"]
    assert meta == {
        "harness": "claude",
        "namespace": "runtime", "binding": binding,
        "implementation": "inspector",
        "outcome": "observed",
    }, meta


def main():
    # 1. Default launch: unrestricted model choices and inherited default effort
    choices_doc, effort_doc = launch_and_inspect(check_bindings=True)
    assert_meta(choices_doc, "model.choices")
    assert_meta(effort_doc, "effort")

    choices = choices_doc["result"]
    assert len(choices["known_models"]) > 0, choices
    families = {m["family"] for m in choices["known_models"]}
    assert {"haiku", "sonnet", "opus"}.issubset(families), families
    assert choices["restricted"] is False, choices
    assert choices["available_models"] is None, choices
    assert choices["active_model"] is None, choices
    assert choices["active_model_source"] == "default", choices
    assert choices["turn_active"] is False, choices
    assert choices["overlay_active"] is False, choices

    effort = effort_doc["result"]
    assert effort["effective"] is None, effort
    assert effort["effective_known"] is None, effort
    assert effort["source"] == "default", effort
    assert effort["session_effort_kind"] == "inherit", effort
    assert effort["session_effort_level"] is None, effort
    assert effort["env_effort_level"] is None, effort
    assert effort["settings_effort_level"] is None, effort
    assert effort["turn_active"] is False, effort

    # 2. Settings availableModels + effortLevel
    choices_set, effort_set = launch_and_inspect(
        settings={"availableModels": ["sonnet", "haiku"], "effortLevel": "medium"}
    )
    assert_meta(choices_set, "model.choices")
    assert_meta(effort_set, "effort")
    assert choices_set["result"]["restricted"] is True, choices_set
    assert choices_set["result"]["available_models"] == ["sonnet", "haiku"], choices_set
    assert effort_set["result"]["effective"] == "medium", effort_set
    assert effort_set["result"]["effective_known"] is True, effort_set
    assert effort_set["result"]["source"] == "settings_legacy", effort_set
    assert effort_set["result"]["settings_legacy_effort"] == "medium", effort_set
    assert effort_set["result"]["settings_effort_level"] == "medium", effort_set

    # 3. Env CLAUDE_CODE_EFFORT_LEVEL without CLI --effort
    _, effort_env = launch_and_inspect(extra_env={"CLAUDE_CODE_EFFORT_LEVEL": "max"})
    assert_meta(effort_env, "effort")
    assert effort_env["result"]["effective"] == "max", effort_env
    assert effort_env["result"]["effective_known"] is True, effort_env
    assert effort_env["result"]["source"] == "env", effort_env
    assert effort_env["result"]["session_effort_kind"] == "inherit", effort_env
    assert effort_env["result"]["env_effort_level"] == "max", effort_env

    # 4. CLI --effort overrides both env and settings
    _, effort_cli = launch_and_inspect(
        extra_args=["--effort", "low"],
        extra_env={"CLAUDE_CODE_EFFORT_LEVEL": "max"},
        settings={"effortLevel": "high"},
    )
    assert_meta(effort_cli, "effort")
    assert effort_cli["result"]["effective"] == "low", effort_cli
    assert effort_cli["result"]["effective_known"] is True, effort_cli
    assert effort_cli["result"]["source"] == "session", effort_cli
    assert effort_cli["result"]["session_effort_kind"] == "level", effort_cli
    assert effort_cli["result"]["session_effort_level"] == "low", effort_cli
    assert effort_cli["result"]["env_effort_level"] == "max", effort_cli
    assert effort_cli["result"]["settings_legacy_effort"] == "high", effort_cli

    print("ok: claude_runtime")


if __name__ == "__main__":
    main()
