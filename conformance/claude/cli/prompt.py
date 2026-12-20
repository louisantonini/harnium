"""Integration checks for cli.prompt with a disposable Claude home, PTY, and local Messages API."""

MEMBERS = ['cli.prompt']

import errno
import fcntl
import json
import os
from pathlib import Path
import pty
import select
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time
from http.server import ThreadingHTTPServer

sys.dont_write_bytecode = True
from fixture import Messages, requests, harnctl


def run_pty_launch(home: Path, env: dict, args: list[str], expected_prompt: str, sock: Path | None = None):
    master, slave = pty.openpty()
    output = bytearray()
    proc = None
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
        proc = subprocess.Popen(
            [*harnctl, "cli", "launch", *args],
            cwd=home,
            env=env,
            stdin=slave,
            stdout=slave,
            stderr=slave,
            close_fds=True,
        )
        os.close(slave)
        slave = -1

        deadline = time.monotonic() + 20.0
        while time.monotonic() < deadline and proc.poll() is None:
            if select.select([master], [], [], 0.1)[0]:
                try:
                    chunk = os.read(master, 8192)
                except OSError as exc:
                    if exc.errno == errno.EIO:
                        break
                    raise
                if not chunk:
                    break
                output.extend(chunk)
            if requests and b"local-ok" in output:
                break

        assert proc.poll() is None, (
            "Interactive launch with --prompt exited prematurely",
            proc.returncode,
            output[-400:],
        )
        assert requests, ("No mock Messages request observed", output[-400:])
        assert any(
            expected_prompt in json.dumps(req.get("messages"))
            for req in requests
            if "messages" in req
        ), (expected_prompt, requests)
        assert b"local-ok" in output, output[-400:]

        if sock is not None:
            # Verify via the private inspector that the interactive session is live and observed the reply.
            reply_deadline = time.monotonic() + 10.0
            last_reply = None
            while time.monotonic() < reply_deadline:
                if select.select([master], [], [], 0.05)[0]:
                    try:
                        output.extend(os.read(master, 8192))
                    except OSError:
                        pass
                res = subprocess.run(
                    [*harnctl, "runtime", "inspect", "reply", "--socket", str(sock)],
                    cwd=home,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    timeout=10,
                    text=True,
                )
                if res.returncode == 0:
                    payload = json.loads(res.stdout)
                    last_reply = payload["result"]
                    if "local-ok" in (last_reply.get("text") or ""):
                        break
                time.sleep(0.15)
            assert last_reply and "local-ok" in (last_reply.get("text") or ""), last_reply
            assert proc.poll() is None, "Session should remain interactive after initial prompt"
    finally:
        if slave >= 0:
            os.close(slave)
        if proc is not None and proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(3)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
        os.close(master)


def check(home: Path, port: int) -> None:
    config = home / ".claude"
    config.mkdir()
    sock = home / "prompt.sock"
    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        TMPDIR=str(home),
        CLAUDE_CONFIG_DIR=str(config),
        ANTHROPIC_AUTH_TOKEN="local-test",
        ANTHROPIC_BASE_URL=f"http://127.0.0.1:{port}",
        DISABLE_AUTOUPDATER="1",
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
        TERM="xterm-256color",
    )

    def invoke(*args):
        return subprocess.run(
            [*harnctl, *args],
            cwd=home,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=20,
            text=True,
        )

    caps_proc = invoke("capabilities")
    assert caps_proc.returncode == 0, (caps_proc.stderr, caps_proc.stdout[:300])
    caps = json.loads(caps_proc.stdout)["result"]
    assert caps["version_match"], caps["installed_version"]

    prompt_ref = caps["reference"]["cli.prompt"]
    assert (
        prompt_ref["implemented"] is True
        and prompt_ref["verified"] is True
        and prompt_ref["available"] is True
        and prompt_ref["parameter"] == "prompt"
        and prompt_ref["command"] == "cli launch"
    ), prompt_ref
    launch_inputs = {
        item["name"]: item for item in caps["reference"]["launch"]["contract"]["inputs"]
    }
    assert launch_inputs["prompt"]["long"] == "prompt", launch_inputs["prompt"]
    assert launch_inputs["prompt"]["type"] == "string", launch_inputs["prompt"]
    assert launch_inputs["prompt"]["required"] is False, launch_inputs["prompt"]

    (config / ".claude.json").write_text(
        json.dumps(
            dict(
                hasCompletedOnboarding=True,
                theme="dark",
                lastOnboardingVersion=caps["installed_version"],
                projects={str(home): dict(hasTrustDialogAccepted=True)},
            )
        )
    )

    # Positive: typed --prompt composes with --model and --inspect-socket in an interactive PTY.
    requests.clear()
    run_pty_launch(
        home,
        env,
        [
            "--inspect-socket",
            str(sock),
            "--model",
            "claude-haiku-4-5-20251001",
            "--prompt",
            "initial-prompt-marker-alpha",
        ],
        expected_prompt="initial-prompt-marker-alpha",
        sock=sock,
    )
    assert any(req.get("model") == "claude-haiku-4-5-20251001" for req in requests), requests

    # Positive: hyphen-leading initial prompt is protected by `--` and composes with --setting-sources.
    requests.clear()
    run_pty_launch(
        home,
        env,
        [
            "--setting-sources",
            "",
            "--prompt=- dash-prompt-marker-beta",
        ],
        expected_prompt="- dash-prompt-marker-beta",
    )

    # Negative: invalid or conflicting --prompt invocations fail closed before launching Claude.
    for bad in (
        ("--prompt",),
        ("--prompt", ""),
        ("--prompt", "   \n\t "),
        ("--prompt", "bad\x1bprompt"),
        ("--prompt", "one", "--prompt", "two"),
        ("--prompt", "hi", "--", "extra"),
        ("--prompt", "hi", "--", "agents"),
        ("--prompt", "hi", "--", "--", "extra"),
        ("--prompt", "hi", "--", "-p"),
        ("--prompt", "hi", "--", "--print"),
        ("--prompt", "hi", "--", "--bg"),
        ("--prompt", "hi", "--", "--verbose", "extra"),
        ("--prompt", "hi", "--", "--permission-mode", "plan", "extra"),
    ):
        requests.clear()
        res = invoke("cli", "launch", *bad)
        assert res.returncode != 0 and not res.stdout and not requests, (
            bad,
            res.returncode,
            res.stderr,
            requests,
        )

    print("cli.prompt interactive PTY, composable, inspector, and negative checks passed.")


if __name__ == "__main__":
    with (
        tempfile.TemporaryDirectory() as tmp,
        ThreadingHTTPServer(("127.0.0.1", 0), Messages) as server,
    ):
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp).resolve(), server.server_port)
        finally:
            server.shutdown()
