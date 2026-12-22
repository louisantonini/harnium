"""Verify native PreCompact manual compaction interception (veto vs allow) in an isolated interactive PTY fixture."""

EVENTS = ['hook.PreCompact', 'hook.PostCompact']

import fcntl
import json
import os
from pathlib import Path
import pty
import secrets
import select
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.dont_write_bytecode = True
from verification.fixtures.claude.fixture import hook_observer, harnctl

requests = []


class CompactMessages(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        requests.append(body)
        reply = f"local-compact-reply-{secrets.token_hex(8)}"
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        def event(kind, **fields):
            data = json.dumps(dict(type=kind, **fields))
            self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())

        event("message_start", message=dict(
            id=f"msg_{len(requests)}", type="message", role="assistant",
            model=body["model"], content=[], usage=dict(input_tokens=8, output_tokens=0)))
        event("content_block_start", index=0, content_block=dict(type="text", text=""))
        event("content_block_delta", index=0, delta=dict(type="text_delta", text=reply))
        event("content_block_stop", index=0)
        event("message_delta", delta=dict(stop_reason="end_turn", stop_sequence=None),
              usage=dict(output_tokens=1))
        event("message_stop")


def check_rejected_inputs(home, env):
    non_exec = home / "non-exec-pre-compact"
    non_exec.write_text("#!/usr/bin/env python3\n")
    non_exec.chmod(0o600)
    requests.clear()
    bad_exec = subprocess.run(
        [*harnctl, "cli", "launch", "--on", "PreCompact", non_exec,
         "--", "-p", "--", "pre-compact-rejected"],
        env=env, cwd=home, timeout=20, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert bad_exec.returncode != 0 and not requests, (bad_exec.returncode, bad_exec.stderr, requests)

    exec_hook = home / "exec-pre-compact"
    exec_hook.write_text("#!/usr/bin/env python3\n")
    exec_hook.chmod(0o700)
    native_conflict = subprocess.run(
        [*harnctl, "cli", "launch", "--on", "PreCompact", exec_hook,
         "--", "--settings={}", "-p", "--", "pre-compact-rejected"],
        env=env, cwd=home, timeout=20, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert native_conflict.returncode != 0 and not requests, (
        native_conflict.returncode, native_conflict.stderr, requests)

    settings_file = home / "extra-settings.json"
    settings_file.write_text("{}")
    flag_conflict = subprocess.run(
        [*harnctl, "cli", "launch", "--settings", settings_file, "--on", "PreCompact", exec_hook,
         "--", "-p", "--", "pre-compact-rejected"],
        env=env, cwd=home, timeout=20, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert flag_conflict.returncode != 0 and not requests, (
        flag_conflict.returncode, flag_conflict.stderr, requests)

    bad_event = subprocess.run(
        [*harnctl, "cli", "launch", "--on", "Pre-Compact", exec_hook,
         "--", "-p", "--", "pre-compact-rejected"],
        env=env, cwd=home, timeout=20, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert bad_event.returncode != 0 and not requests, (
        bad_event.returncode, bad_event.stderr, requests)
    print("PreCompact launch validation rejected non-executable handlers, invalid events and --settings conflicts.")


def check_manual_compact_interception(home, env):
    hook = home / "pre-compact-hook"
    hook.write_text("""#!/usr/bin/env python3
import json, sys
from pathlib import Path
event = json.load(sys.stdin)
""" + hook_observer() + """
assert Path(event["cwd"]).resolve() == Path.cwd()
with (Path.cwd() / "compact-events.jsonl").open("a") as fh:
    fh.write(json.dumps(event) + "\\n")
if event["hook_event_name"] == "PreCompact":
    mode = (Path.cwd() / "compact-mode").read_text().strip()
    if mode == "veto":
        print("fixture-pre-compact-veto", file=sys.stderr)
        sys.exit(2)
""")
    hook.chmod(0o700)
    log = home / "compact-events.jsonl"
    if log.exists():
        log.unlink()
    mode_file = home / "compact-mode"
    mode_file.write_text("veto")

    pty_env = dict(env, TERM="xterm-256color")
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
    proc = subprocess.Popen(
        [*harnctl, "cli", "launch",
         "--on", "SessionStart", hook,
         "--on", "PreCompact", hook,
         "--on", "PostCompact", hook],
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

        # Run one conversation turn so /compact has transcript content to compact.
        requests.clear()
        os.write(master, b"seed compact conversation\r")
        buf, replied = drain_until(lambda b: b"local-compact-reply-" in b, timeout=15.0)
        assert replied and len(requests) >= 1, ("initial turn did not complete", len(requests), buf[-300:])
        time.sleep(0.3)

        # 1. Veto manual /compact via PreCompact exit code 2.
        requests.clear()
        os.write(master, b"/compact keep-notes")
        time.sleep(0.2)
        os.write(master, b"\r")
        buf, saw_veto = drain_until(
            lambda _b: any(e["hook_event_name"] == "PreCompact" for e in read_events()),
            timeout=15.0)
        assert saw_veto, ("PreCompact veto did not fire", read_events(), buf[-300:])
        # Drain briefly to ensure no compaction request or PostCompact fires after veto.
        drain_until(lambda _b: False, timeout=1.0)
        veto_events = read_events()
        assert [e["hook_event_name"] for e in veto_events] == ["SessionStart", "PreCompact"], veto_events
        assert not requests, f"Vetoed compaction still reached local endpoint: {len(requests)}"

        # 2. Allow manual /compact and verify compaction request, SessionStart(source='compact') and PostCompact.
        mode_file.write_text("allow")
        requests.clear()
        os.write(master, b"/compact focus-summary")
        time.sleep(0.2)
        os.write(master, b"\r")
        buf, saw_post = drain_until(
            lambda _b: (
                sum(1 for e in read_events() if e["hook_event_name"] == "PreCompact") >= 2
                and any(e["hook_event_name"] == "PostCompact" for e in read_events())
            ),
            timeout=15.0)
        assert saw_post, ("Allowed compaction did not complete", read_events(), buf[-300:])
        assert len(requests) >= 1, "Allowed compaction did not invoke model summarization"

        # Clean exit.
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
        "SessionStart",
        "PreCompact",
        "PreCompact",
        "SessionStart",
        "PostCompact",
    ], events
    start_init, pre_veto, pre_allow, start_compact, post_compact = events
    sid = start_init["session_id"]
    transcript = start_init["transcript_path"]

    assert start_init["source"] == "startup", start_init
    assert pre_veto["session_id"] == sid and pre_veto["transcript_path"] == transcript, pre_veto
    assert pre_veto["trigger"] == "manual" and pre_veto["custom_instructions"] == "keep-notes", pre_veto
    assert isinstance(pre_veto.get("prompt_id"), str) and pre_veto["prompt_id"], pre_veto

    assert pre_allow["session_id"] == sid and pre_allow["transcript_path"] == transcript, pre_allow
    assert pre_allow["trigger"] == "manual" and pre_allow["custom_instructions"] == "focus-summary", pre_allow
    assert isinstance(pre_allow.get("prompt_id"), str) and pre_allow["prompt_id"], pre_allow

    assert start_compact["session_id"] == sid and start_compact["source"] == "compact", start_compact
    assert post_compact["session_id"] == sid and post_compact["trigger"] == "manual", post_compact
    assert isinstance(post_compact.get("compact_summary"), str) and post_compact["compact_summary"], post_compact

    requests.clear()
    resumed = subprocess.run(
        ["claude", "--resume", sid, "-p", "--output-format", "json", "after-compact-cedar"],
        env=env, cwd=home, timeout=30, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    assert resumed.returncode == 0, resumed.stderr
    assert json.loads(resumed.stdout)["session_id"] == sid
    inputs = [json.dumps(r["messages"]) for r in requests]
    continuation, = [text for text in inputs if "after-compact-cedar" in text]
    assert post_compact["compact_summary"] in continuation, (post_compact["compact_summary"], continuation[-500:])

    print("PreCompact verified: manual /compact veto blocked compaction and allow completed with SessionStart(compact) and PostCompact.")


def check(home, server):
    config = home / ".claude"
    config.mkdir()
    env = dict(
        PATH=os.environ["PATH"], HOME=str(home), TMPDIR=str(home),
        CLAUDE_CONFIG_DIR=str(config), ANTHROPIC_AUTH_TOKEN="local-test",
        ANTHROPIC_BASE_URL=f"http://127.0.0.1:{server.server_port}",
        DISABLE_AUTOUPDATER="1", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1")
    (config / ".claude.json").write_text(json.dumps(dict(
        hasCompletedOnboarding=True, theme="dark",
        projects={str(home): dict(hasTrustDialogAccepted=True)})))
    check_rejected_inputs(home, env)
    check_manual_compact_interception(home, env)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), CompactMessages) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp).resolve(), server)
        finally:
            server.shutdown()
