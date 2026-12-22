"""Verify native SessionEnd lifecycle observation, exact reason/identity and timing limits."""

EVENTS = ['hook.SessionEnd']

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
from verification.fixtures.claude.fixture import hook_observer, Messages, requests, harnctl


def check_rejected_inputs(home, env):
    non_exec = home / "non-exec-session-end"
    non_exec.write_text("#!/usr/bin/env python3\n")
    non_exec.chmod(0o600)
    requests.clear()
    bad_exec = subprocess.run(
        [*harnctl, "cli", "launch", "--on", "SessionEnd", non_exec,
         "--", "-p", "--", "session-end-rejected"],
        env=env, cwd=home, timeout=20, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert bad_exec.returncode != 0 and not requests, (bad_exec.returncode, bad_exec.stderr, requests)

    exec_hook = home / "exec-session-end"
    exec_hook.write_text("#!/usr/bin/env python3\n")
    exec_hook.chmod(0o700)
    native_conflict = subprocess.run(
        [*harnctl, "cli", "launch", "--on", "SessionEnd", exec_hook,
         "--", "--settings={}", "-p", "--", "session-end-rejected"],
        env=env, cwd=home, timeout=20, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert native_conflict.returncode != 0 and not requests, (
        native_conflict.returncode, native_conflict.stderr, requests)

    settings_file = home / "extra-settings.json"
    settings_file.write_text("{}")
    flag_conflict = subprocess.run(
        [*harnctl, "cli", "launch", "--settings", settings_file, "--on", "SessionEnd", exec_hook,
         "--", "-p", "--", "session-end-rejected"],
        env=env, cwd=home, timeout=20, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert flag_conflict.returncode != 0 and not requests, (
        flag_conflict.returncode, flag_conflict.stderr, requests)

    bad_event = subprocess.run(
        [*harnctl, "cli", "launch", "--on", "Session-End", exec_hook,
         "--", "-p", "--", "session-end-rejected"],
        env=env, cwd=home, timeout=20, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert bad_event.returncode != 0 and not requests, (
        bad_event.returncode, bad_event.stderr, requests)
    print("SessionEnd launch validation rejected non-executable handlers, invalid events and --settings conflicts.")


def check_print_identity_and_observation(home, env):
    hook = home / "session-end-print"
    hook.write_text("""#!/usr/bin/env python3
import json, sys
from pathlib import Path
event = json.load(sys.stdin)
""" + hook_observer() + """
assert Path(event["cwd"]).resolve() == Path.cwd()
with (Path.cwd() / "print-events.jsonl").open("a") as fh:
    fh.write(json.dumps(event) + "\\n")
if event["hook_event_name"] == "SessionEnd":
    mode = (Path.cwd() / "print-mode").read_text().strip()
    if mode == "block":
        print(json.dumps({"decision": "block", "reason": "fixture-session-end-block"}))
    elif mode == "exit2":
        print("fixture-session-end-fail", file=sys.stderr)
        sys.exit(2)
""")
    hook.chmod(0o700)
    log = home / "print-events.jsonl"
    mode_file = home / "print-mode"

    for mode in ("observe", "block", "exit2"):
        requests.clear()
        if log.exists():
            log.unlink()
        mode_file.write_text(mode)
        result = subprocess.run(
            [*harnctl, "cli", "launch",
             "--on", "SessionStart", hook,
             "--on", "SessionEnd", hook,
             "--", "-p", "--output-format", "json", "--", f"session-end-print-{mode}"],
            env=env, cwd=home, timeout=30, stdin=subprocess.DEVNULL, capture_output=True, text=True)
        assert result.returncode == 0, (mode, result.returncode, result.stderr, result.stdout)
        output = json.loads(result.stdout)
        sid = output["session_id"]
        assert sid, output

        events = [json.loads(line) for line in log.read_text().splitlines()]
        assert [e["hook_event_name"] for e in events] == ["SessionStart", "SessionEnd"], (mode, events)
        start, end = events
        assert start["source"] == "startup", start
        assert end["reason"] == "other", end
        assert start["session_id"] == sid and end["session_id"] == sid, (mode, sid, start, end)
        assert end["transcript_path"] == start["transcript_path"], (start, end)
        transcript = Path(end["transcript_path"])
        assert transcript.is_file() and sid in transcript.name, end["transcript_path"]
        assert isinstance(end.get("prompt_id"), str) and end["prompt_id"], end

        probe_requests = [
            req for req in requests
            if f"session-end-print-{mode}" in json.dumps(req.get("messages", []))
        ]
        assert len(probe_requests) == 1, (mode, len(probe_requests))
        if mode == "exit2":
            assert "fixture-session-end-fail" in result.stderr, result.stderr

    print("SessionEnd observed print-mode termination with exact session identity, reason='other' and non-blocking behavior.")


def check_interactive_reasons_and_identity(home, env):
    hook = home / "session-end-pty"
    hook.write_text("""#!/usr/bin/env python3
import json, sys
from pathlib import Path
event = json.load(sys.stdin)
""" + hook_observer() + """
assert Path(event["cwd"]).resolve() == Path.cwd()
with (Path.cwd() / "pty-events.jsonl").open("a") as fh:
    fh.write(json.dumps(event) + "\\n")
""")
    hook.chmod(0o700)
    log = home / "pty-events.jsonl"
    if log.exists():
        log.unlink()

    pty_env = dict(env, TERM="xterm-256color")
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
    proc = subprocess.Popen(
        [*harnctl, "cli", "launch",
         "--on", "SessionStart", hook,
         "--on", "SessionEnd", hook],
        cwd=home, env=pty_env, stdin=slave, stdout=slave, stderr=slave, start_new_session=True)
    os.close(slave)

    def read_events():
        if not log.exists():
            return []
        return [json.loads(line) for line in log.read_text().splitlines() if line.strip()]

    def drain_until(predicate, timeout=15.0):
        buf = bytearray()
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if select.select([master], [], [], 0.05)[0]:
                try:
                    chunk = os.read(master, 8192)
                    if not chunk:
                        break
                    buf.extend(chunk)
                except OSError:
                    break
            if predicate(buf):
                return buf, True
            if proc.poll() is not None:
                break
        return buf, predicate(buf)

    try:
        buf, ready = drain_until(
            lambda b: "❯".encode() in b and len(read_events()) >= 1,
            timeout=15.0)
        assert ready, ("PTY prompt or initial SessionStart timed out", read_events(), buf[-300:])

        os.write(master, b"/clear")
        time.sleep(0.2)
        os.write(master, b"\r")
        _, cleared = drain_until(
            lambda _b: sum(1 for e in read_events() if e.get("hook_event_name") == "SessionStart") >= 2,
            timeout=12.0)
        assert cleared, ("/clear did not produce SessionEnd + new SessionStart", read_events())

        time.sleep(0.2)
        os.write(master, b"/exit")
        time.sleep(0.2)
        os.write(master, b"\r")
        time.sleep(0.2)
        os.write(master, b"\r")
        drain_until(lambda _b: proc.poll() is not None, timeout=12.0)
        rc = proc.wait(timeout=5.0)
        assert rc == 0, (rc, read_events())
    finally:
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
        os.close(master)

    events = read_events()
    assert [e["hook_event_name"] for e in events] == [
        "SessionStart", "SessionEnd", "SessionStart", "SessionEnd"
    ], events
    start_1, end_clear, start_2, end_exit = events

    assert start_1["source"] == "startup", start_1
    assert end_clear["reason"] == "clear", end_clear
    assert end_clear["session_id"] == start_1["session_id"], (start_1, end_clear)
    assert end_clear["transcript_path"] == start_1["transcript_path"], (start_1, end_clear)

    assert start_2["source"] == "clear", start_2
    assert start_2["session_id"] != start_1["session_id"], (start_1, start_2)
    assert end_exit["reason"] == "prompt_input_exit", end_exit
    assert end_exit["session_id"] == start_2["session_id"], (start_2, end_exit)
    assert end_exit["transcript_path"] == start_2["transcript_path"], (start_2, end_exit)

    print("SessionEnd observed interactive /clear (reason='clear') and /exit (reason='prompt_input_exit') with exact session identity.")


def check_timing_limits(home, env):
    hook = home / "session-end-timing"
    hook.write_text("""#!/usr/bin/env python3
import json, sys, time
from pathlib import Path
event = json.load(sys.stdin)
""" + hook_observer() + """
assert event["hook_event_name"] == "SessionEnd"
assert Path(event["cwd"]).resolve() == Path.cwd()
cfg = json.loads((Path.cwd() / "timing-cfg.json").read_text())
tag = cfg["tag"]
(Path.cwd() / f"{tag}.started").write_text(json.dumps({
    "session_id": event["session_id"],
    "reason": event["reason"],
}))
time.sleep(cfg["sleep"])
(Path.cwd() / f"{tag}.finished").write_text("done")
""")
    hook.chmod(0o700)
    cfg_file = home / "timing-cfg.json"

    # Default SessionEnd hook timeout (~1.5s) aborts a 3.5s handler without blocking exit.
    cfg_file.write_text(json.dumps({"tag": "default", "sleep": 3.5}))
    default_res = subprocess.run(
        [*harnctl, "cli", "launch", "--on", "SessionEnd", hook,
         "--", "-p", "--output-format", "json", "--", "session-end-timeout-default"],
        env=env, cwd=home, timeout=30, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert default_res.returncode == 0, (default_res.returncode, default_res.stderr, default_res.stdout)
    default_sid = json.loads(default_res.stdout)["session_id"]
    default_started = json.loads((home / "default.started").read_text())
    assert default_started == {"session_id": default_sid, "reason": "other"}, default_started
    assert not (home / "default.finished").exists(), "Default SessionEnd timeout did not abort 3.5s handler"

    # CLAUDE_CODE_SESSIONEND_HOOKS_TIMEOUT_MS=4000 allows a 2.2s handler to finish cleanly.
    cfg_file.write_text(json.dumps({"tag": "extended", "sleep": 2.2}))
    extended_env = dict(env, CLAUDE_CODE_SESSIONEND_HOOKS_TIMEOUT_MS="4000")
    extended_res = subprocess.run(
        [*harnctl, "cli", "launch", "--on", "SessionEnd", hook,
         "--", "-p", "--output-format", "json", "--", "session-end-timeout-extended"],
        env=extended_env, cwd=home, timeout=30, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert extended_res.returncode == 0, (extended_res.returncode, extended_res.stderr, extended_res.stdout)
    extended_sid = json.loads(extended_res.stdout)["session_id"]
    extended_started = json.loads((home / "extended.started").read_text())
    assert extended_started == {"session_id": extended_sid, "reason": "other"}, extended_started
    assert (home / "extended.finished").read_text() == "done"

    print("SessionEnd timing limits verified: default timeout aborts slow handlers and CLAUDE_CODE_SESSIONEND_HOOKS_TIMEOUT_MS extends completion.")


def check(home, server):
    config = home / ".claude"
    config.mkdir()
    env = dict(PATH=os.environ["PATH"], HOME=str(home), TMPDIR=str(home),
               CLAUDE_CONFIG_DIR=str(config), ANTHROPIC_AUTH_TOKEN="local-test",
               ANTHROPIC_BASE_URL=f"http://127.0.0.1:{server.server_port}",
               DISABLE_AUTOUPDATER="1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1")
    (config / ".claude.json").write_text(json.dumps(dict(
        hasCompletedOnboarding=True, theme="dark",
        projects={str(home): dict(hasTrustDialogAccepted=True)})))
    check_rejected_inputs(home, env)
    check_print_identity_and_observation(home, env)
    check_interactive_reasons_and_identity(home, env)
    check_timing_limits(home, env)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Messages) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp).resolve(), server)
        finally:
            server.shutdown()
