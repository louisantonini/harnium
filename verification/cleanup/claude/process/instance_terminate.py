"""Cleanup check for claude process/instance.terminate with live target and unaffected sibling."""

MEMBERS = ["instance.terminate"]

import errno
import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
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

from verification.fixtures.filesystem_fixture import snapshot

sys.dont_write_bytecode = True

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE_ARG = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None

READY_TIMEOUT_S = 20.0
EXIT_TIMEOUT_S = 8.0
SETTLE_TIMEOUT_S = 2.0
SCRIPT_DEADLINE_S = 90


def _ps_field(pid: int, field: str) -> str:
    res = subprocess.run(
        ["ps", "-p", str(pid), "-o", f"{field}="],
        env=dict(os.environ, TZ="UTC", LC_ALL="C"),
        capture_output=True,
        text=True,
        timeout=5,
    )
    return res.stdout.strip() if res.returncode == 0 else ""


def process_table() -> list[dict]:
    res = subprocess.run(
        ["ps", "-axo", "pid=,ppid=,pgid=,stat=,comm="],
        capture_output=True,
        text=True,
        timeout=5,
    )
    if res.returncode != 0:
        return []
    rows = []
    for line in res.stdout.splitlines():
        parts = line.split(None, 4)
        if len(parts) < 5:
            continue
        try:
            pid, ppid, pgid = int(parts[0]), int(parts[1]), int(parts[2])
        except ValueError:
            continue
        rows.append({"pid": pid, "ppid": ppid, "pgid": pgid, "stat": parts[3], "comm": parts[4].strip()})
    return rows


def ps_info(pid: int, *, include_identity: bool = False) -> dict | None:
    res = subprocess.run(
        ["ps", "-p", str(pid), "-o", "pid=,ppid=,pgid=,tty=,stat=,comm="],
        env=dict(os.environ, TZ="UTC", LC_ALL="C"),
        capture_output=True,
        text=True,
        timeout=5,
    )
    out = res.stdout.strip()
    if res.returncode != 0 or not out:
        return None
    parts = out.split(None, 5)
    if len(parts) < 6:
        return None
    info = {
        "pid": int(parts[0]),
        "ppid": int(parts[1]),
        "pgid": int(parts[2]),
        "tty": parts[3],
        "stat": parts[4],
        "comm": parts[5].strip(),
    }
    if include_identity:
        info["lstart"] = _ps_field(pid, "lstart")
        info["args"] = _ps_field(pid, "args")
    return info


def descendants_of(root_pid: int, *, include_identity: bool = False) -> list[dict]:
    rows = process_table()
    by_ppid: dict[int, list[dict]] = {}
    for row in rows:
        by_ppid.setdefault(row["ppid"], []).append(row)
    found = []
    queue = list(by_ppid.get(root_pid, []))
    seen = {root_pid}
    while queue:
        cur = queue.pop(0)
        if cur["pid"] in seen:
            continue
        seen.add(cur["pid"])
        if include_identity:
            enriched = ps_info(cur["pid"], include_identity=True)
            if enriched is not None:
                cur = enriched
        found.append(cur)
        queue.extend(by_ppid.get(cur["pid"], []))
    return found


def is_gone(pid: int) -> bool:
    try:
        os.kill(pid, 0)
        alive = True
    except ProcessLookupError:
        alive = False
    except PermissionError:
        alive = True
    if alive:
        return False
    return ps_info(pid) is None


def pgid_alive(pgid: int) -> bool:
    try:
        os.killpg(pgid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


def _verify_owned(cur: dict, expected: dict, root_pgid: int) -> None:
    if cur["pgid"] != root_pgid:
        raise RuntimeError(f"refusing to signal outside owned pgid {root_pgid}: {cur}")
    if expected.get("lstart") and cur.get("lstart") != expected["lstart"]:
        raise RuntimeError(f"refusing to signal PID-reused process {cur} vs {expected}")
    if cur["comm"] != expected["comm"] or cur.get("args") != expected.get("args"):
        raise RuntimeError(f"refusing to signal mismatched process {cur} vs {expected}")


def reap_owned_pid(expected: dict, root_pgid: int) -> None:
    pid = expected["pid"]
    cur = ps_info(pid, include_identity=True)
    if cur is None:
        return
    _verify_owned(cur, expected, root_pgid)
    try:
        os.kill(pid, signal.SIGTERM)
    except ProcessLookupError:
        return
    deadline = time.monotonic() + 1.5
    while time.monotonic() < deadline:
        if is_gone(pid):
            return
        time.sleep(0.05)
    cur = ps_info(pid, include_identity=True)
    if cur is None:
        return
    _verify_owned(cur, expected, root_pgid)
    try:
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        return
    deadline = time.monotonic() + 1.0
    while time.monotonic() < deadline:
        if is_gone(pid):
            return
        time.sleep(0.05)


class _ReusableThreadingHTTPServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


class LocalMessagesServer:
    """Loopback Anthropic Messages SSE server for isolated interactive Claude sessions."""

    def __init__(self):
        self.lock = threading.Lock()
        self.messages_reqs: list[dict] = []
        outer = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length)
                path = self.path.split("?")[0]
                if path == "/v1/messages/count_tokens":
                    resp = json.dumps({"input_tokens": 10}).encode()
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(resp)))
                    self.end_headers()
                    self.wfile.write(resp)
                    return
                if path != "/v1/messages":
                    self.send_response(404)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                body = json.loads(raw)
                with outer.lock:
                    outer.messages_reqs.append(body)
                    idx = len(outer.messages_reqs)
                try:
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Cache-Control", "no-cache")
                    self.send_header("Connection", "close")
                    self.end_headers()

                    def emit(kind: str, **fields):
                        payload = json.dumps({"type": kind, **fields})
                        self.wfile.write(f"event: {kind}\ndata: {payload}\n\n".encode("utf-8"))
                        self.wfile.flush()

                    emit(
                        "message_start",
                        message={
                            "id": f"msg_{idx}",
                            "type": "message",
                            "role": "assistant",
                            "model": body["model"],
                            "content": [],
                            "usage": {"input_tokens": 8, "output_tokens": 0},
                        },
                    )
                    emit("content_block_start", index=0, content_block={"type": "text", "text": ""})
                    emit("content_block_delta", index=0, delta={"type": "text_delta", "text": "local-ok"})
                    emit("content_block_stop", index=0)
                    emit(
                        "message_delta",
                        delta={"stop_reason": "end_turn", "stop_sequence": None},
                        usage={"output_tokens": 1},
                    )
                    emit("message_stop")
                except (BrokenPipeError, ConnectionResetError, OSError):
                    pass

        self._server = _ReusableThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self._server.server_address[1]
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self._server.shutdown()
        self._server.server_close()


def drain_ready(master: int, output: bytearray) -> bool:
    if not select.select([master], [], [], 0.1)[0]:
        return True
    try:
        chunk = os.read(master, 8192)
    except OSError as exc:
        if exc.errno == errno.EIO:
            return False
        raise
    if not chunk:
        return False
    output.extend(chunk)
    if b"\x1b[6n" in chunk:
        try:
            os.write(master, b"\x1b[1;1R")
        except OSError:
            pass
    return True


def _acquire_ctty(slave_fd: int):
    def _preexec():
        os.setsid()
        fcntl.ioctl(slave_fd, termios.TIOCSCTTY, 0)
    return _preexec


def start_idle_session(prompt: str, project: Path, env: dict) -> tuple[subprocess.Popen, int, dict, dict]:
    master, slave = pty.openpty()
    proc = None
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
        proc = subprocess.Popen(
            ["claude", prompt],
            cwd=project,
            env=env,
            stdin=slave,
            stdout=slave,
            stderr=slave,
            preexec_fn=_acquire_ctty(slave),
        )
        os.close(slave)
        slave = -1

        output = bytearray()
        deadline = time.monotonic() + READY_TIMEOUT_S
        discovered = None
        while time.monotonic() < deadline and proc.poll() is None:
            drain_ready(master, output)
            res = subprocess.run(
                [str(BINARY), "claude", "registry", "session", "discover", "--project", str(project)],
                cwd=project,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=10,
            )
            if res.returncode == 0:
                rows = json.loads(res.stdout)["result"]["sessions"]
                match = next((r for r in rows if r["pid"] == proc.pid), None)
                if match and match["status"] == "idle" and b"local-ok" in output:
                    discovered = match
                    break
        assert proc.poll() is None, f"claude pid={proc.pid} exited early: {output[-300:]!r}"
        assert discovered is not None, f"claude pid={proc.pid} did not reach idle in registry"

        info = ps_info(proc.pid, include_identity=True)
        assert info is not None, f"missing ps info for {proc.pid}"
        assert os.path.basename(info["comm"]) == "claude", info
        assert info["ppid"] == os.getpid() and info["pgid"] == proc.pid, info
        assert info["tty"].startswith("tty"), info
        assert discovered["live"] is True and discovered["entrypoint"] == "cli", discovered
        assert discovered["started_at"] is not None, discovered
        return proc, master, info, discovered
    except BaseException:
        if slave >= 0:
            os.close(slave)
        if master >= 0:
            os.close(master)
        if proc is not None and proc.poll() is None:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.wait(timeout=5)
        raise


def cleanup_pty_process(proc: subprocess.Popen | None, master: int, tracked: list[dict], identity: dict | None) -> None:
    if master >= 0:
        try:
            os.close(master)
        except OSError:
            pass
    if proc is None:
        return
    extra = descendants_of(proc.pid, include_identity=True)
    if proc.poll() is None:
        cur = ps_info(proc.pid, include_identity=True)
        if cur is not None and identity is not None:
            _verify_owned(cur, identity, proc.pid)
        proc.terminate()
        try:
            proc.wait(timeout=3)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=3)
    seen = set()
    for p in tracked + extra:
        if p["pid"] in seen:
            continue
        seen.add(p["pid"])
        reap_owned_pid(p, proc.pid)
    assert not pgid_alive(proc.pid), f"owned pgid {proc.pid} still alive after cleanup"


def main() -> None:
    def _on_alarm(signum, frame):
        raise TimeoutError(f"claude process/instance_terminate exceeded {SCRIPT_DEADLINE_S}s deadline")

    signal.signal(signal.SIGALRM, _on_alarm)
    signal.alarm(SCRIPT_DEADLINE_S)
    try:
        with tempfile.TemporaryDirectory(prefix="harnctl-cu-cc-proc-") as tmp, LocalMessagesServer() as srv:
            root = Path(tmp).resolve()
            proj_a = root / "proj-a"
            proj_b = root / "proj-b"
            home = root / "home"
            config = root / ".claude"
            for d in (proj_a, proj_b, home, config):
                d.mkdir()
            (proj_a / "marker.txt").write_text("keep-unchanged\n", encoding="utf-8")
            (proj_b / "other.txt").write_text("keep-other\n", encoding="utf-8")

            trace_file = TRACE_ARG if TRACE_ARG is not None else root / "trace.jsonl"
            if not trace_file.exists():
                trace_file.touch(mode=0o600)

            env = {
                "PATH": os.environ["PATH"],
                "HOME": str(home),
                "XDG_CONFIG_HOME": str(home),
                "XDG_CACHE_HOME": str(home),
                "CLAUDE_CONFIG_DIR": str(config),
                "TMPDIR": str(root),
                "ANTHROPIC_AUTH_TOKEN": "local-test",
                "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{srv.port}",
                "DISABLE_AUTOUPDATER": "1",
                "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
                "TERM": "xterm-256color",
            }
            rev_res = subprocess.run(
                [str(BINARY), "claude", "bindings"],
                cwd=proj_a,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=10,
                check=True,
            )
            revision = os.environ.get("HARNCTL_TARGET_REVISION") or json.loads(rev_res.stdout)["result"]["installed_version"]
            (config / ".claude.json").write_text(
                json.dumps(
                    {
                        "hasCompletedOnboarding": True,
                        "theme": "dark",
                        "lastOnboardingVersion": revision,
                        "projects": {
                            str(proj_a): {"hasTrustDialogAccepted": True},
                            str(proj_b): {"hasTrustDialogAccepted": True},
                        },
                    }
                ),
                encoding="utf-8",
            )

            target_proc = sibling_proc = fresh_proc = None
            target_master = sibling_master = fresh_master = -1
            target_info = sibling_info = fresh_info = None
            target_tracked: list[dict] = []
            sibling_tracked: list[dict] = []
            fresh_tracked: list[dict] = []
            try:
                target_proc, target_master, target_info, target_row = start_idle_session("TARGET_SEED", proj_a, env)
                sibling_proc, sibling_master, sibling_info, sibling_row = start_idle_session("SIBLING_SEED", proj_a, env)
                target_tracked = descendants_of(target_proc.pid, include_identity=True)
                sibling_tracked = descendants_of(sibling_proc.pid, include_identity=True)

                before_a = snapshot(proj_a)
                before_b = snapshot(proj_b)

                assert target_row["session_id"] != sibling_row["session_id"]
                assert target_row["pid"] != sibling_row["pid"]

                # Fail-closed checks must reject mismatches without harming target or sibling.
                with subprocess.Popen(
                    ["/bin/sleep", "30"],
                    cwd=proj_a,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                ) as non_tty:
                    try:
                        bad_cases = [
                            ["--project", str(proj_b), "--session", target_row["session_id"], "--pid", str(target_proc.pid), "--started-at", str(target_row["started_at"])],
                            ["--project", str(proj_a), "--session", target_row["session_id"], "--pid", str(sibling_proc.pid), "--started-at", str(target_row["started_at"])],
                            ["--project", str(proj_a), "--session", sibling_row["session_id"], "--pid", str(target_proc.pid), "--started-at", str(target_row["started_at"])],
                            ["--project", str(proj_a), "--session", target_row["session_id"], "--pid", str(target_proc.pid), "--started-at", str(target_row["started_at"] + 1)],
                            ["--project", str(proj_a), "--session", target_row["session_id"], "--pid", str(non_tty.pid), "--started-at", str(target_row["started_at"])],
                        ]
                        for bad in bad_cases:
                            res = subprocess.run(
                                [str(BINARY), "claude", "process", "instance", "terminate", *bad],
                                cwd=proj_a,
                                env=env,
                                stdin=subprocess.DEVNULL,
                                capture_output=True,
                                text=True,
                                timeout=10,
                            )
                            assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout, res.stderr)
                    finally:
                        non_tty.terminate()
                        non_tty.wait(timeout=5)

                assert target_proc.poll() is None and sibling_proc.poll() is None

                # Terminate target by exact identity with trace enabled.
                # Reap target_proc as soon as it exits so macOS kill(pid, 0) observes ESRCH.
                term_proc = subprocess.Popen(
                    [
                        str(BINARY),
                        "claude",
                        f"--trace={trace_file}",
                        "process",
                        "instance",
                        "terminate",
                        "--project",
                        str(proj_a),
                        "--session",
                        target_row["session_id"],
                        "--pid",
                        str(target_proc.pid),
                        "--started-at",
                        str(target_row["started_at"]),
                    ],
                    cwd=proj_a,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                )
                term_dl = time.monotonic() + 15.0
                target_rc = None
                target_out = bytearray()
                while time.monotonic() < term_dl:
                    if target_rc is None:
                        drain_ready(target_master, target_out)
                        target_rc = target_proc.poll()
                    if term_proc.poll() is not None:
                        break
                    time.sleep(0.02)
                if term_proc.poll() is None:
                    term_proc.kill()
                    term_proc.wait(timeout=5)
                    raise TimeoutError("harnctl claude process instance terminate timed out")
                term_stdout, term_stderr = term_proc.communicate(timeout=5)
                assert term_proc.returncode == 0, f"terminate failed rc={term_proc.returncode}: {term_stderr}"
                payload = json.loads(term_stdout)
                assert payload["meta"] == {
                    "harness": "claude",
                    "namespace": "process",
                    "binding": "instance.terminate",
                    "implementation": "process-signal",
                    "outcome": "confirmed",
                }, payload
                assert payload["result"] == {
                    "pid": target_proc.pid,
                    "session_id": target_row["session_id"],
                    "signal": "SIGTERM",
                    "exited": True,
                }, payload

                if target_rc is None:
                    target_rc = target_proc.wait(timeout=EXIT_TIMEOUT_S)
                rc = target_rc
                assert rc in (0, 143, -signal.SIGTERM), f"unexpected target exit code {rc}"
                deadline = time.monotonic() + SETTLE_TIMEOUT_S
                while time.monotonic() < deadline and (not is_gone(target_proc.pid) or pgid_alive(target_proc.pid)):
                    time.sleep(0.05)
                assert is_gone(target_proc.pid), f"target pid {target_proc.pid} still present"
                assert not pgid_alive(target_proc.pid), f"target pgid {target_proc.pid} still alive"
                assert all(is_gone(d["pid"]) for d in target_tracked), target_tracked

                # Re-running terminate on the exited target fails closed.
                retry_res = subprocess.run(
                    [
                        str(BINARY),
                        "claude",
                        "process",
                        "instance",
                        "terminate",
                        "--project",
                        str(proj_a),
                        "--session",
                        target_row["session_id"],
                        "--pid",
                        str(target_proc.pid),
                        "--started-at",
                        str(target_row["started_at"]),
                    ],
                    cwd=proj_a,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    text=True,
                    timeout=10,
                )
                assert retry_res.returncode != 0 and not retry_res.stdout, retry_res

                # Positive evidence that sibling survived untouched and remains responsive.
                assert sibling_proc.poll() is None, "sibling exited when target was terminated"
                sib_now = ps_info(sibling_proc.pid, include_identity=True)
                assert sib_now is not None and sib_now["lstart"] == sibling_info["lstart"], (sib_now, sibling_info)

                disc_after = subprocess.run(
                    [str(BINARY), "claude", "registry", "session", "discover", "--project", str(proj_a)],
                    cwd=proj_a,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    text=True,
                    timeout=10,
                    check=True,
                )
                disc_res = json.loads(disc_after.stdout)["result"]
                assert [s["pid"] for s in disc_res["sessions"]] == [sibling_proc.pid], disc_res
                assert disc_res["sessions"][0]["status"] == "idle", disc_res
                assert not (config / "sessions" / f"{target_proc.pid}.json").exists(), (
                    "terminated session registry file unexpectedly remained"
                )

                os.write(sibling_master, b"/exit\r")
                sib_out = bytearray()
                sib_dl = time.monotonic() + EXIT_TIMEOUT_S
                while time.monotonic() < sib_dl and sibling_proc.poll() is None:
                    if not drain_ready(sibling_master, sib_out):
                        time.sleep(0.05)
                assert sibling_proc.wait(timeout=2) == 0, f"sibling did not exit cleanly after /exit"
                assert is_gone(sibling_proc.pid) and not pgid_alive(sibling_proc.pid)

                # Fresh launch in same project works cleanly after target termination.
                fresh_proc, fresh_master, fresh_info, _ = start_idle_session("FRESH_SEED", proj_a, env)
                fresh_tracked = descendants_of(fresh_proc.pid, include_identity=True)
                os.write(fresh_master, b"/exit\r")
                fresh_out = bytearray()
                fresh_dl = time.monotonic() + EXIT_TIMEOUT_S
                while time.monotonic() < fresh_dl and fresh_proc.poll() is None:
                    if not drain_ready(fresh_master, fresh_out):
                        time.sleep(0.05)
                assert fresh_proc.wait(timeout=2) == 0

                assert snapshot(proj_a) == before_a, "proj_a modified"
                assert snapshot(proj_b) == before_b, "proj_b modified"
            finally:
                cleanup_pty_process(fresh_proc, fresh_master, fresh_tracked, fresh_info)
                cleanup_pty_process(sibling_proc, sibling_master, sibling_tracked, sibling_info)
                cleanup_pty_process(target_proc, target_master, target_tracked, target_info)
    finally:
        signal.alarm(0)


if __name__ == "__main__":
    main()
