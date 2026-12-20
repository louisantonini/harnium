"""Focused isolated Claude integration test for interactive session discovery."""

MEMBERS = ['session.discover', 'session.peer.features']

import errno
import fcntl
import json
import os
from pathlib import Path
import pty
import re
import select
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time
from http.server import ThreadingHTTPServer

sys.dont_write_bytecode = True
from fixture import Messages, harnctl, requests


class SessionMessages(Messages):
    peer = None
    writer_started = threading.Event()
    release_writer = threading.Event()

    def tool_request(self, body):
        messages = json.dumps(body["messages"])
        if "sender-fixture" in messages and "tool_result" not in messages:
            return "SendMessage", dict(to=self.peer, message="peer-delivery-probe", summary="peer test")
        if "overlapping-writer" in messages:
            self.writer_started.set()
            assert self.release_writer.wait(20)



def start_pty(cmd, cwd: Path, env: dict):
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
    proc = subprocess.Popen(
        cmd,
        cwd=cwd,
        env=env,
        stdin=slave,
        stdout=slave,
        stderr=slave,
        start_new_session=True,
    )
    os.close(slave)
    return proc, master


def drain(master: int, duration: float = 0.1) -> None:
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


def stop_pty(proc, master: int) -> None:
    if proc is not None and proc.poll() is None:
        os.killpg(proc.pid, signal.SIGTERM)
        try:
            proc.wait(timeout=3)
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.wait(timeout=3)
    os.close(master)


def run_test(home: Path, port: int) -> None:
    os.chmod(home, 0o700)
    config = home / ".claude"
    config.mkdir(mode=0o700)
    proj_a = home / "proj-a"
    proj_a_sub = proj_a / "sub"
    proj_b = home / "proj-b"
    proj_a_sub.mkdir(parents=True)
    proj_b.mkdir()
    sock = home / "live.sock"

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

    def invoke(*args, cwd: Path = home, timeout: float = 15.0):
        return subprocess.run(
            [*harnctl, *args],
            cwd=cwd,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=timeout,
            text=True,
        )

    caps_proc = invoke("bindings", timeout=20.0)
    assert caps_proc.returncode == 0, (caps_proc.returncode, caps_proc.stderr)
    caps = json.loads(caps_proc.stdout)["result"]
    assert caps["version_match"], caps["installed_version"]
    disc_cap = caps["interfaces"]["registry"]["session.discover"]
    assert disc_cap["implemented"] is True, disc_cap
    assert disc_cap["available"] is True, disc_cap
    assert disc_cap["command"] == "registry session discover", disc_cap

    (config / ".claude.json").write_text(
        json.dumps(
            dict(
                hasCompletedOnboarding=True,
                theme="dark",
                lastOnboardingVersion=caps["installed_version"],
                projects={
                    str(proj_a): dict(hasTrustDialogAccepted=True),
                    str(proj_b): dict(hasTrustDialogAccepted=True),
                },
            )
        )
    )

    # Empty discovery before any interactive sessions start.
    empty = invoke("registry", "session", "discover", "--project", str(proj_a))
    assert empty.returncode == 0, empty.stderr
    empty_body = json.loads(empty.stdout)
    assert empty_body["meta"] == {
        "harness": "claude",
        "namespace": "registry", "binding": "session.discover",
        "implementation": "sessions-registry",
        "outcome": "observed",
    }
    assert empty_body["result"]["sessions"] == []

    plain_proc = None
    plain_master = -1
    inspected_proc = None
    inspected_master = -1
    try:
        # 1. Start a live interactive Claude session WITHOUT --inspect-socket in proj_a.
        plain_proc, plain_master = start_pty(
            ["claude", "--permission-mode", "plan", "--effort", "low",
             "--append-system-prompt", "discovery-marker", "discovery-seed"],
            proj_a, env,
        )

        found_plain = None
        deadline = time.monotonic() + 12.0
        while time.monotonic() < deadline:
            drain(plain_master, 0.1)
            assert plain_proc.poll() is None, "plain interactive Claude exited early"
            res = invoke("registry", "session", "discover", "--project", str(proj_a))
            assert res.returncode == 0, res.stderr
            body = json.loads(res.stdout)
            if requests and body["result"]["sessions"] and body["result"]["sessions"][0]["status"] == "idle":
                found_plain = body["result"]["sessions"][0]
                break
        assert found_plain is not None, "Plain interactive Claude session not discovered"
        assert found_plain["pid"] == plain_proc.pid, found_plain
        assert found_plain["cwd"] == str(proj_a), found_plain
        assert found_plain["kind"] == "interactive", found_plain
        assert found_plain["version"] == caps["installed_version"], found_plain
        assert found_plain["live"] is True, found_plain
        assert found_plain["id"] == f"interactive:{plain_proc.pid}:{found_plain['session_id']}"
        assert found_plain["attachment"] == {
            "available": False,
            "kind": "inspector",
            "reason": "inspector_not_activated_or_unspecified",
            "socket": None,
        }, found_plain

        # Verify output sanitization: no internal messaging socket or peer secrets.
        raw_json = json.dumps(found_plain)
        for forbidden in ("messagingSocketPath", "peerToken", "procStart", "pidDomain", "/tmp/cc-socks/"):
            assert forbidden not in raw_json, (forbidden, raw_json)

        # Verify exact project filter rejects sibling, child, and parent directories.
        for other_dir in (proj_b, proj_a_sub, home):
            other = invoke("registry", "session", "discover", "--project", str(other_dir))
            assert other.returncode == 0, other.stderr
            other_res = json.loads(other.stdout)["result"]
            assert other_res["sessions"] == [], (other_dir, other_res)
            assert other_res["skipped"]["other_project"] >= 1, (other_dir, other_res)

        # The registry identifies live clients. The transcript describes the last persisted turn.
        sid = found_plain["session_id"]
        transcript, = (config / "projects").glob(f"*/{sid}.jsonl")
        records = [json.loads(line) for line in transcript.read_text().splitlines()]
        assistant = next(row for row in reversed(records) if row["type"] == "assistant")
        assert assistant["message"]["model"] == requests[-1]["model"]
        assert assistant["effort"] == requests[-1]["output_config"]["effort"] == "low"
        assert any(row["type"] == "permission-mode" and row["permissionMode"] == "plan" for row in records)
        assert any("discovery-marker" in str(row.get("attachment", {}).get("systemPrompt")) for row in records)
        assert not {"permissionMode", "effort", "model"}.intersection(found_plain)

        # A foreground registry record identifies a peer, outside the background attach namespace.
        client, fd = start_pty(["claude", "attach", sid], proj_a, env)
        try:
            output = bytearray()
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline:
                if not select.select([fd], [], [], .1)[0]:
                    if client.poll() is not None:
                        break
                    continue
                try:
                    chunk = os.read(fd, 8192)
                except OSError as exc:
                    if exc.errno != errno.EIO:
                        raise
                    break
                if not chunk:
                    break
                output.extend(chunk)
            assert client.wait(timeout=2) == 1
            plain = re.sub(rb"\x1b\[[0-9;?]*[a-zA-Z]", b"", output)
            assert b"No session matching" in plain and sid.encode() in plain, plain[:250]
        finally:
            stop_pty(client, fd)

        record = json.loads((config / "sessions" / f"{plain_proc.pid}.json").read_text())
        assert record["peerProtocol"] == 1 and "notify_idle" in record["peerFeatures"]
        peer = invoke("registry", "session", "peer-features", "--instance", found_plain["id"])
        assert peer.returncode == 0, peer.stderr
        assert json.loads(peer.stdout)["result"] == {
            "id": found_plain["id"], "protocol": record["peerProtocol"], "features": record["peerFeatures"]
        }
        SessionMessages.peer = record["name"]
        assert SessionMessages.peer and record["sessionId"] == sid
        with subprocess.Popen(["claude", "-p", "--allowedTools", "SendMessage", "--", "sender-fixture"],
                              cwd=proj_a, env=env, stdin=subprocess.DEVNULL,
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as sender:
            try:
                deadline = time.monotonic() + 16
                while time.monotonic() < deadline:
                    drain(plain_master, .1)
                    if sender.poll() is not None and any(
                        "discovery-seed" in str(r["messages"]) and "peer-delivery-probe" in str(r["messages"])
                        for r in requests
                    ):
                        break
                else:
                    raise AssertionError("peer message did not reach the original session's model request")
                assert sender.returncode == 0 and plain_proc.poll() is None
            finally:
                sender.kill()

        # A sender receipt alone cannot establish delivery. Check the recipient's persisted origin too.
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            drain(plain_master, .1)
            if any((row.get("origin") or {}).get("kind") == "peer" and "peer-delivery-probe" in str(row)
                   for row in map(json.loads, transcript.read_text().splitlines())):
                break
        else:
            raise AssertionError("missing peer origin in the receiving transcript")

        # 2. Open the same session through another live client with a private inspector.
        inspected_proc, inspected_master = start_pty(
            [*harnctl, "cli", "launch", "--resume", sid, "--inspect-socket", str(sock), "--", "--permission-mode", "acceptEdits"],
            proj_a,
            env,
        )

        # Wait until both sessions are registered and the inspector socket is ready.
        both = None
        deadline = time.monotonic() + 15.0
        while time.monotonic() < deadline:
            drain(plain_master, 0.05)
            drain(inspected_master, 0.05)
            assert inspected_proc.poll() is None, "inspected interactive Claude exited early"
            res = invoke("registry", "session", "discover", "--project", str(proj_a), "--socket", str(sock))
            if res.returncode == 0:
                sessions = json.loads(res.stdout)["result"]["sessions"]
                if (len(sessions) == 2 and all(s["session_id"] == sid and s["status"] == "idle" for s in sessions)
                        and any(s["attachment"]["available"] for s in sessions)):
                    both = sessions
                    break
        assert both is not None, "Inspected interactive session not discovered with matching socket"

        by_pid = {s["pid"]: s for s in both}
        assert plain_proc.pid in by_pid and inspected_proc.pid in by_pid, by_pid
        assert by_pid[inspected_proc.pid]["attachment"] == {
            "available": True,
            "kind": "inspector",
            "reason": None,
            "socket": str(sock),
        }, by_pid[inspected_proc.pid]
        assert by_pid[plain_proc.pid]["attachment"] == {
            "available": False,
            "kind": "inspector",
            "reason": "socket_belongs_to_other_instance",
            "socket": None,
        }, by_pid[plain_proc.pid]

        assert {s["session_id"] for s in both} == {sid}
        assert len({s["id"] for s in both}) == 2

        observed = invoke("transcript", "message", "origin", "--file", str(transcript))
        assert observed.returncode == 0 and any(row["origin_kind"] == "peer" for row in json.loads(observed.stdout)["result"]["entries"])

        # A non-interactive writer can resume the same UUID while both terminals are idle.
        with subprocess.Popen(
            ["claude", "--resume", sid, "-p", "--output-format", "json", "overlapping-writer"],
            cwd=proj_a, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            text=True,
        ) as writer:
            try:
                assert SessionMessages.writer_started.wait(12)
                overlapping = invoke("registry", "session", "discover", "--project", str(proj_a))
                rows = json.loads(overlapping.stdout)["result"]["sessions"]
                assert {r["session_id"] for r in rows} == {sid}
                assert {r["pid"]: r["status"] for r in rows} == {
                    plain_proc.pid: "idle", inspected_proc.pid: "idle", writer.pid: "busy",
                }, rows
            finally:
                SessionMessages.release_writer.set()
                try:
                    output, err = writer.communicate(timeout=10)
                except subprocess.TimeoutExpired:
                    writer.kill()
                    raise
            assert writer.returncode == 0, err
            assert json.loads(output)["session_id"] == sid

        # Negative cases: invalid socket and invalid project fail closed.
        missing_sock = home / "missing.sock"
        assert invoke("registry", "session", "discover", "--socket", str(missing_sock)).returncode != 0
        assert invoke("registry", "session", "discover", "--project", str(home / "no-such-dir")).returncode != 0
        assert invoke("registry", "session", "discover", "--bogus").returncode != 0
    finally:
        if inspected_master != -1:
            stop_pty(inspected_proc, inspected_master)
        if plain_master != -1:
            stop_pty(plain_proc, plain_master)

    # After exit, stale <pid>.json files remain in sessions/ and must be filtered out as stale,
    # and the dead inspector socket must fail closed.
    stale = invoke("registry", "session", "peer-features", "--instance", found_plain["id"])
    assert stale.returncode != 0 and not stale.stdout
    after = invoke("registry", "session", "discover", "--project", str(proj_a))
    assert after.returncode == 0, after.stderr
    after_res = json.loads(after.stdout)["result"]
    assert after_res["sessions"] == [], after_res
    assert after_res["skipped"]["stale"] >= 2, after_res

    dead_sock = invoke("registry", "session", "discover", "--project", str(proj_a), "--socket", str(sock))
    assert dead_sock.returncode != 0 and not dead_sock.stdout, (dead_sock.returncode, dead_sock.stdout, dead_sock.stderr)

    print("Claude interactive session discovery (registry, exact project filter, live identity, attachment, sanitization, stale cleanup) verified.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="harnctl-disc-") as tmp, ThreadingHTTPServer(
        ("127.0.0.1", 0), SessionMessages
    ) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            run_test(Path(tmp).resolve(), server.server_port)
        finally:
            server.shutdown()
