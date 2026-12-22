"""Disposable Claude macOS PTY integration test for read-only account usage allowance inspection."""

MEMBERS = ['account.usage']

import base64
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
from verification.fixtures.claude.fixture import harnctl

REVISION = os.environ["HARNCTL_TARGET_REVISION"]

requests = []
response_mode = {"kind": "warning"}


def fake_gateway_jwt() -> str:
    hdr = base64.urlsafe_b64encode(json.dumps({"alg": "none"}).encode()).decode().rstrip("=")
    pay = (
        base64.urlsafe_b64encode(
            json.dumps({"aud": "claude-gateway", "exp": 4102444800}).encode()
        )
        .decode()
        .rstrip("=")
    )
    return f"{hdr}.{pay}.local-test"


class QuotaMessages(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        n = len(requests) + 1
        requests.append((self.path, response_mode["kind"]))

        if response_mode["kind"] == "rejected":
            self.send_response(429)
            self.send_header("Content-Type", "application/json")
            self.send_header("x-should-retry", "false")
            self.send_header("anthropic-ratelimit-unified-status", "rejected")
            self.send_header("anthropic-ratelimit-unified-reset", "1900000000")
            self.send_header("anthropic-ratelimit-unified-representative-claim", "five_hour")
            self.send_header("anthropic-ratelimit-unified-overage-status", "rejected")
            self.send_header(
                "anthropic-ratelimit-unified-overage-disabled-reason", "out_of_credits"
            )
            self.end_headers()
            self.wfile.write(
                json.dumps(
                    {
                        "type": "error",
                        "error": {
                            "type": "rate_limit_error",
                            "message": "rate limit reached",
                        },
                    }
                ).encode()
            )
            self.wfile.flush()
            return

        if response_mode["kind"] == "zero":
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("anthropic-ratelimit-unified-status", "allowed")
            self.send_header("anthropic-ratelimit-unified-reset", "1900000000")
            self.send_header("anthropic-ratelimit-unified-representative-claim", "five_hour")
            self.send_header("anthropic-ratelimit-unified-5h-status", "allowed")
            self.send_header("anthropic-ratelimit-unified-5h-utilization", "0")
            self.send_header("anthropic-ratelimit-unified-5h-reset", "1900000000")
            self.end_headers()
        else:
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("anthropic-ratelimit-unified-status", "allowed_warning")
            self.send_header("anthropic-ratelimit-unified-reset", "1900000000")
            self.send_header("anthropic-ratelimit-unified-representative-claim", "five_hour")
            self.send_header("anthropic-ratelimit-unified-5h-status", "allowed_warning")
            self.send_header("anthropic-ratelimit-unified-5h-utilization", "0.425")
            self.send_header("anthropic-ratelimit-unified-5h-reset", "1900000000")
            self.send_header("anthropic-ratelimit-unified-7d-status", "allowed")
            self.send_header("anthropic-ratelimit-unified-7d-utilization", "0.35")
            self.send_header("anthropic-ratelimit-unified-7d-reset", "1900500000")
            self.send_header("anthropic-ratelimit-unified-overage-status", "allowed")
            self.send_header("anthropic-ratelimit-unified-overage-reset", "1901000000")
            self.end_headers()

        def event(kind, **fields):
            data = json.dumps(dict(type=kind, **fields))
            self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())
            self.wfile.flush()

        event(
            "message_start",
            message=dict(
                id=f"msg_{n}",
                type="message",
                role="assistant",
                model=body["model"],
                content=[],
                usage=dict(input_tokens=10, output_tokens=1),
            ),
        )
        event("content_block_start", index=0, content_block=dict(type="text", text=""))
        event("content_block_delta", index=0, delta=dict(type="text_delta", text=f"ok-{n}"))
        event("content_block_stop", index=0)
        event(
            "message_delta",
            delta=dict(stop_reason="end_turn", stop_sequence=None),
            usage=dict(output_tokens=2),
        )
        event("message_stop")


def launch_claude(home: Path, config: Path, sock: Path, port: int, token: str):
    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(home),
        TMPDIR=str(home),
        CLAUDE_CONFIG_DIR=str(config),
        ANTHROPIC_AUTH_TOKEN=token,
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
                lastOnboardingVersion=REVISION,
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
        [*harnctl, "cli", "launch", "--inspect-socket", str(sock), "--model", "haiku"],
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

    return invoke, drain, wait_ready, wait_idle, close


def run_gateway_quota_lifecycle(port: int) -> None:
    requests.clear()
    response_mode["kind"] = "warning"
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-clq-") as tmp:
        home = Path(tmp).resolve()
        os.chmod(home, 0o700)
        config = home / ".claude"
        config.mkdir()
        sock = home / "quota.sock"

        invoke, drain, wait_ready, wait_idle, close = launch_claude(
            home, config, sock, port, fake_gateway_jwt()
        )
        try:
            # Missing socket fails closed.
            missing_sock = home / "missing.sock"
            assert invoke("runtime", "inspect", "account.usage", "--socket", str(missing_sock)).returncode != 0

            wait_ready()

            caps_no_sock = json.loads(invoke("bindings", timeout=20.0).stdout)["result"]
            assert caps_no_sock["version_match"]
            assert caps_no_sock["interfaces"]["runtime"]["account.usage"]["implemented"] is True
            assert caps_no_sock["interfaces"]["runtime"]["account.usage"]["available"] is None
            assert "interactive.command.usage" not in caps_no_sock["interfaces"]["runtime"]

            caps_with_sock = json.loads(
                invoke("bindings", "--socket", str(sock), timeout=20.0).stdout
            )["result"]
            assert caps_with_sock["interfaces"]["runtime"]["account.usage"]["available"] is True

            # Wrong --instance fails closed.
            assert (
                invoke(
                    "runtime",
                    "inspect",
                    "account.usage",
                    "--socket",
                    str(sock),
                    "--instance",
                    "nonexistent-instance",
                ).returncode
                != 0
            )

            # 1. Initial state before any turn: default state preserves native status="allowed" without conflating details.
            before_reqs = len(requests)
            r0 = invoke("runtime", "inspect", "account.usage", "--socket", str(sock))
            assert r0.returncode == 0, (r0.returncode, r0.stderr)
            payload0 = json.loads(r0.stdout)
            assert payload0["meta"] == dict(
                harness="claude",
                namespace="runtime", binding="account.usage",
                implementation="inspector",
                outcome="observed",
            )
            u0 = payload0["result"]
            assert u0["allowance_status"] == "default", u0
            assert u0["details_observed"] is False, u0
            assert u0["status"] == "allowed", u0
            assert u0["status_known"] is True, u0
            assert u0["rate_limit_type"] is None, u0
            assert u0["rate_limit_type_known"] is None, u0
            assert u0["utilization"] is None, u0
            assert u0["resets_at"] is None, u0
            assert u0["is_using_overage"] is False, u0
            assert u0["fallback_available"] is False, u0
            assert u0["overage_status"] is None, u0
            assert u0["overage_status_known"] is None, u0
            assert u0["overage_resets_at"] is None, u0
            assert u0["overage_disabled_reason"] is None, u0
            assert u0["overage_scope"] is None, u0
            assert u0["daily_cap_paused"] is False, u0
            assert u0["grace_active"] is False, u0
            assert u0["extra"] == {}, u0
            assert u0["omitted_fields"] == [], u0
            assert u0["turn_active"] is False, u0
            assert len(requests) == before_reqs, "read-only inspect must not trigger API requests"

            # 2. After turn 1 with unified rate-limit headers: observed allowance status with unrounded float utilization.
            sent1 = invoke("runtime", "send", "--socket", str(sock), "--text", "quota probe turn 1")
            assert sent1.returncode == 0, (sent1.returncode, sent1.stderr)
            wait_idle(1)

            before_reqs = len(requests)
            r1 = invoke("runtime", "inspect", "account.usage", "--socket", str(sock))
            assert r1.returncode == 0, (r1.returncode, r1.stderr)
            u1 = json.loads(r1.stdout)["result"]
            assert u1["allowance_status"] == "observed", u1
            assert u1["details_observed"] is True, u1
            assert u1["status"] == "allowed_warning", u1
            assert u1["status_known"] is True, u1
            assert u1["rate_limit_type"] in ("five_hour", "seven_day"), u1
            assert u1["rate_limit_type_known"] is True, u1
            expected_util = 0.425 if u1["rate_limit_type"] == "five_hour" else 0.35
            assert u1["utilization"] == expected_util, u1
            assert isinstance(u1["resets_at"], int) and u1["resets_at"] >= 1900000000, u1
            assert u1["overage_status"] == "allowed", u1
            assert u1["overage_status_known"] is True, u1
            assert u1["overage_resets_at"] == 1901000000, u1
            assert u1["is_using_overage"] is False, u1
            assert u1["turn_active"] is False, u1
            assert len(requests) == before_reqs, "read-only inspect must not trigger API requests"

            # 2b. Zero utilization with status="allowed" stays observed (not default/unavailable).
            response_mode["kind"] = "zero"
            sent1b = invoke("runtime", "send", "--socket", str(sock), "--text", "quota probe turn zero")
            assert sent1b.returncode == 0, (sent1b.returncode, sent1b.stderr)
            wait_idle(2)

            r1b = invoke("runtime", "inspect", "account.usage", "--socket", str(sock))
            assert r1b.returncode == 0, (r1b.returncode, r1b.stderr)
            u1b = json.loads(r1b.stdout)["result"]
            assert u1b["allowance_status"] == "observed", u1b
            assert u1b["details_observed"] is True, u1b
            assert u1b["status"] == "allowed", u1b
            assert u1b["rate_limit_type"] == "five_hour", u1b
            assert u1b["utilization"] in (None, 0), u1b
            assert u1b["resets_at"] == 1900000000, u1b

            # 3. After turn 3 with 429 rejected headers: rejected allowance + overage disabled reason.
            response_mode["kind"] = "rejected"
            sent2 = invoke("runtime", "send", "--socket", str(sock), "--text", "quota probe turn 2")
            assert sent2.returncode == 0, (sent2.returncode, sent2.stderr)
            wait_idle(3)

            before_reqs = len(requests)
            r2 = invoke("runtime", "inspect", "account.usage", "--socket", str(sock))
            assert r2.returncode == 0, (r2.returncode, r2.stderr)
            u2 = json.loads(r2.stdout)["result"]
            assert u2["allowance_status"] == "observed", u2
            assert u2["details_observed"] is True, u2
            assert u2["status"] == "rejected", u2
            assert u2["rate_limit_type"] == "five_hour", u2
            assert u2["resets_at"] == 1900000000, u2
            assert u2["overage_status"] == "rejected", u2
            assert u2["overage_disabled_reason"] == "out_of_credits", u2
            assert len(requests) == before_reqs, "read-only inspect must not trigger API requests"
        finally:
            close()


def run_non_gateway_unavailable_check(port: int) -> None:
    requests.clear()
    response_mode["kind"] = "warning"
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-clq-ng-") as tmp:
        home = Path(tmp).resolve()
        os.chmod(home, 0o700)
        config = home / ".claude"
        config.mkdir()
        sock = home / "quota.sock"

        invoke, drain, wait_ready, wait_idle, close = launch_claude(
            home, config, sock, port, "local-non-gateway-token"
        )
        try:
            wait_ready()
            sent = invoke("runtime", "send", "--socket", str(sock), "--text", "non-gateway turn")
            assert sent.returncode == 0, (sent.returncode, sent.stderr)
            wait_idle(1)

            r = invoke("runtime", "inspect", "account.usage", "--socket", str(sock))
            assert r.returncode == 0, (r.returncode, r.stderr)
            u = json.loads(r.stdout)["result"]
            assert u["allowance_status"] == "default", u
            assert u["details_observed"] is False, u
            assert u["status"] == "allowed", u
            assert u["status_known"] is True, u
        finally:
            close()


def main() -> None:
    server = ThreadingHTTPServer(("127.0.0.1", 0), QuotaMessages)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        port = server.server_address[1]
        run_gateway_quota_lifecycle(port)
        run_non_gateway_unavailable_check(port)
    finally:
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    main()
