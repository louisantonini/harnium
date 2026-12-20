"""Disposable Claude 2.1.332 macOS PTY integration test for read-only runtime context usage."""

MEMBERS = ['context.usage']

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
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.dont_write_bytecode = True
from fixture import harnctl

requests = []


class ContextMessages(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        n = len(requests) + 1
        requests.append((self.path, body.get("model")))
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        def event(kind, **fields):
            data = json.dumps(dict(type=kind, **fields))
            self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())
            self.wfile.flush()

        in_tok = 1000 * n + 10
        cache_create = 200 * n + 2
        cache_read = 300 * n + 3
        out_tok = 50 * n + 5

        event(
            "message_start",
            message=dict(
                id=f"msg_{n}",
                type="message",
                role="assistant",
                model=body["model"],
                content=[],
                usage=dict(
                    input_tokens=in_tok,
                    cache_creation_input_tokens=cache_create,
                    cache_read_input_tokens=cache_read,
                    output_tokens=1,
                ),
            ),
        )
        event("content_block_start", index=0, content_block=dict(type="text", text=""))
        event(
            "content_block_delta",
            index=0,
            delta=dict(type="text_delta", text=f"<summary>local-ok-{n}</summary>"),
        )
        event("content_block_stop", index=0)
        event(
            "message_delta",
            delta=dict(stop_reason="end_turn", stop_sequence=None),
            usage=dict(output_tokens=out_tok),
        )
        event("message_stop")


def launch_claude(home: Path, config: Path, sock: Path, port: int, extra_args=()):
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

    def wait_ready(timeout: float = 15.0) -> None:
        deadline = time.monotonic() + timeout
        last = None
        while time.monotonic() < deadline:
            drain()
            assert proc.poll() is None, "claude exited early"
            last = invoke("runtime", "inspect", "draft", "--socket", str(sock), timeout=5.0)
            if last.returncode == 0:
                return
        raise AssertionError(("timed out waiting for claude TUI", last.stderr if last else None))

    def wait_idle(min_reqs: int, timeout: float = 15.0) -> None:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            drain(0.05)
            ts = invoke("runtime", "inspect", "turn.status", "--socket", str(sock), timeout=5.0)
            if ts.returncode == 0:
                st = json.loads(ts.stdout)["result"]
                if len(requests) >= min_reqs and not st["query_active"] and not st["loading"]:
                    drain(0.25)
                    return
        raise AssertionError(("timed out waiting for turn completion", len(requests), min_reqs))

    def close() -> None:
        if proc.poll() is None:
            os.killpg(proc.pid, signal.SIGTERM)
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait(timeout=3)
        os.close(master)

    return invoke, master, drain, wait_ready, wait_idle, close


def run_context_lifecycle(port: int) -> None:
    requests.clear()
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-ctx-") as tmp:
        home = Path(tmp).resolve()
        os.chmod(home, 0o700)
        config = home / ".claude"
        config.mkdir()
        sock = home / "context.sock"

        invoke, master, drain, wait_ready, wait_idle, close = launch_claude(
            home, config, sock, port, extra_args=["--model", "haiku"]
        )
        try:
            # Missing socket fails closed.
            missing_sock = home / "missing.sock"
            assert invoke("runtime", "inspect", "context.usage", "--socket", str(missing_sock)).returncode != 0

            wait_ready()

            # Discovery reports context.usage separately from SDK /context inventory.
            caps_no_sock = json.loads(invoke("capabilities", timeout=20.0).stdout)["result"]
            assert caps_no_sock["version_match"]
            assert caps_no_sock["reference"]["context.usage"]["implemented"] is True
            assert caps_no_sock["reference"]["context.usage"]["verified"] is True
            assert caps_no_sock["reference"]["context.usage"]["available"] is None
            assert caps_no_sock["reference"]["context"]["implemented"] is False

            caps_with_sock = json.loads(
                invoke("capabilities", "--socket", str(sock), timeout=20.0).stdout
            )["result"]
            assert caps_with_sock["reference"]["context.usage"]["available"] is True

            # 1. Initial state before any turn: unavailable, no fabricated window or tokens.
            before_reqs = len(requests)
            r0 = invoke("runtime", "inspect", "context.usage", "--socket", str(sock))
            assert r0.returncode == 0, (r0.returncode, r0.stderr)
            payload0 = json.loads(r0.stdout)
            assert payload0["meta"] == dict(
                harness="claude",
                capability="context.usage",
                implementation="inspector",
                outcome="observed",
            )
            c0 = payload0["result"]
            assert c0["token_status"] == "unavailable", c0
            assert c0["context_tokens"] is None
            assert c0["estimated_context_tokens"] is None
            assert c0["observed_usage"] is None
            assert c0["model"] is None
            assert c0["context_window"] is None
            assert c0["max_output_tokens"] is None
            assert c0["context_window_source"] == "unavailable"
            assert c0["compaction"]["compacted"] is False
            assert c0["compaction"]["compaction_count"] == 0
            assert c0["compaction"]["pending_post_compaction"] is False
            assert c0["compaction"]["last_trigger"] is None
            assert c0["compaction"]["pre_tokens"] is None
            assert c0["compaction"]["post_tokens_estimate"] is None
            assert c0["turn_active"] is False
            assert len(requests) == before_reqs, "read-only inspect must not trigger API requests"

            # 2. After turn 1: exact observed API usage and cost_ledger context window.
            sent1 = invoke("runtime", "send", "--socket", str(sock), "--text", "context probe turn 1")
            assert sent1.returncode == 0, (sent1.returncode, sent1.stderr)
            wait_idle(1)

            before_reqs = len(requests)
            r1 = invoke("runtime", "inspect", "context.usage", "--socket", str(sock))
            assert r1.returncode == 0, (r1.returncode, r1.stderr)
            c1 = json.loads(r1.stdout)["result"]
            assert c1["token_status"] == "observed", c1
            assert c1["context_tokens"] == 1570, c1
            assert c1["estimated_context_tokens"] is None
            assert c1["observed_usage"] == dict(
                message_id="msg_1",
                model=c1["model"],
                input_tokens=1010,
                cache_creation_input_tokens=202,
                cache_read_input_tokens=303,
                output_tokens=55,
                total_tokens=1570,
            ), c1
            assert isinstance(c1["model"], str) and "haiku" in c1["model"].lower(), c1
            assert c1["context_window_source"] == "cost_ledger", c1
            assert isinstance(c1["context_window"], int) and c1["context_window"] > 0, c1
            assert isinstance(c1["max_output_tokens"], int) and c1["max_output_tokens"] > 0, c1
            assert c1["compaction"]["compacted"] is False
            assert c1["compaction"]["compaction_count"] == 0
            assert c1["compaction"]["pending_post_compaction"] is False
            assert c1["turn_active"] is False
            assert len(requests) == before_reqs, "read-only inspect must not trigger API requests"

            # 3. After /compact (before next turn): estimated post-compaction tokens, not observed.
            before_compact = len(requests)
            os.write(master, b"/compact\r")
            wait_idle(before_compact + 1)

            before_reqs = len(requests)
            r_cmp = invoke("runtime", "inspect", "context.usage", "--socket", str(sock))
            assert r_cmp.returncode == 0, (r_cmp.returncode, r_cmp.stderr)
            cc = json.loads(r_cmp.stdout)["result"]
            assert cc["token_status"] == "estimated", cc
            assert cc["context_tokens"] is None, cc
            assert isinstance(cc["estimated_context_tokens"], int) and cc["estimated_context_tokens"] > 0, cc
            assert cc["observed_usage"] is None, cc
            assert cc["context_window_source"] == "cost_ledger", cc
            assert cc["context_window"] == c1["context_window"], cc
            assert cc["compaction"]["compacted"] is True, cc
            assert cc["compaction"]["compaction_count"] == 1, cc
            assert cc["compaction"]["pending_post_compaction"] is True, cc
            assert cc["compaction"]["last_trigger"] == "manual", cc
            assert cc["compaction"]["pre_tokens"] == 1570, cc
            assert cc["compaction"]["post_tokens_estimate"] == cc["estimated_context_tokens"], cc
            assert len(requests) == before_reqs, "read-only inspect must not trigger API requests"

            # 4. After turn 2 (post-compaction): observed API usage restored, compacted remains true.
            before_t2 = len(requests)
            sent2 = invoke("runtime", "send", "--socket", str(sock), "--text", "context probe turn 2")
            assert sent2.returncode == 0, (sent2.returncode, sent2.stderr)
            wait_idle(before_t2 + 1)
            n2 = len(requests)
            expected_t2 = (1000 * n2 + 10) + (200 * n2 + 2) + (300 * n2 + 3) + (50 * n2 + 5)

            before_reqs = len(requests)
            r2 = invoke("runtime", "inspect", "context.usage", "--socket", str(sock))
            assert r2.returncode == 0, (r2.returncode, r2.stderr)
            c2 = json.loads(r2.stdout)["result"]
            assert c2["token_status"] == "observed", c2
            assert c2["context_tokens"] == expected_t2, c2
            assert c2["estimated_context_tokens"] is None, c2
            assert c2["observed_usage"]["message_id"] == f"msg_{n2}", c2
            assert c2["observed_usage"]["total_tokens"] == expected_t2, c2
            assert c2["compaction"]["compacted"] is True, c2
            assert c2["compaction"]["compaction_count"] == 1, c2
            assert c2["compaction"]["pending_post_compaction"] is False, c2
            assert len(requests) == before_reqs, "read-only inspect must not trigger API requests"

            # 5. After /clear: resets back to unavailable and uncompacted.
            os.write(master, b"/clear\r")
            deadline = time.monotonic() + 8.0
            c_clear = None
            while time.monotonic() < deadline:
                drain(0.1)
                rc = invoke("runtime", "inspect", "context.usage", "--socket", str(sock))
                if rc.returncode == 0:
                    c_clear = json.loads(rc.stdout)["result"]
                    if c_clear["token_status"] == "unavailable" and c_clear["compaction"]["compacted"] is False:
                        break
            assert c_clear is not None and c_clear["token_status"] == "unavailable", c_clear
            assert c_clear["context_tokens"] is None
            assert c_clear["estimated_context_tokens"] is None
            assert c_clear["observed_usage"] is None
            assert c_clear["context_window"] is None
            assert c_clear["context_window_source"] == "unavailable"
            assert c_clear["compaction"]["compacted"] is False
            assert c_clear["compaction"]["compaction_count"] == 0

            # 6. Unknown --instance identity fails closed.
            bad_inst = invoke(
                "runtime", "inspect", "context.usage", "--socket", str(sock), "--instance", "nonexistent-id"
            )
            assert bad_inst.returncode != 0
        finally:
            close()

        # 7. Dead socket fails closed.
        assert invoke("runtime", "inspect", "context.usage", "--socket", str(sock)).returncode != 0


with ThreadingHTTPServer(("127.0.0.1", 0), ContextMessages) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        run_context_lifecycle(server.server_port)
        print("Read-only interactive context usage inspection verified.")
    finally:
        server.shutdown()
