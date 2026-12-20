"""Cleanup check for antigravity process/instance.terminate with live target and unaffected sibling."""

MEMBERS = ["instance.terminate"]

import errno
import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import secrets
import select
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time

from filesystem_fixture import snapshot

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


class DummyGeminiHandler(BaseHTTPRequestHandler):
    def do_POST(self):
        n = int(self.headers.get("content-length", 0))
        self.rfile.read(n)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        chunk = {
            "candidates": [{"content": {"parts": [{"text": "OK"}], "role": "model"}, "finishReason": "STOP", "index": 0}],
            "usageMetadata": {"promptTokenCount": 8, "candidatesTokenCount": 2, "totalTokenCount": 10},
        }
        self.wfile.write(f"data: {json.dumps(chunk)}\n\n".encode())

    def log_message(self, *args):
        pass


def init_dummy_auth(env: dict, home: Path) -> None:
    with subprocess.Popen(
        ["agy", "acp", "--disable-telemetry"],
        cwd=home,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        bufsize=0,
    ) as proc:
        try:
            for req_id, method, params in (
                (1, "initialize", {"protocolVersion": 1, "clientCapabilities": {}}),
                (2, "authenticate", {"methodId": "gemini-api-key"}),
            ):
                proc.stdin.write((json.dumps({"jsonrpc": "2.0", "id": req_id, "method": method, "params": params}) + "\n").encode())
                deadline = time.monotonic() + 15
                while time.monotonic() < deadline:
                    if select.select([proc.stdout], [], [], max(0.05, deadline - time.monotonic()))[0]:
                        line = proc.stdout.readline().decode()
                        if line and json.loads(line).get("id") == req_id:
                            break
                else:
                    raise TimeoutError(f"agy acp {method} timed out")
        finally:
            if proc.stdin:
                proc.stdin.close()
            if proc.poll() is None:
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)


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


def start_agy_terminal(sid: str, project: Path, env: dict) -> tuple[subprocess.Popen, int, dict, dict]:
    master, slave = pty.openpty()
    proc = None
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 36, 110, 0, 0))
        proc = subprocess.Popen(
            ["agy", "--resume", sid],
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
                [str(BINARY), "antigravity", "process", "instance", "list", "--project", str(project)],
                cwd=project,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=10,
            )
            if res.returncode == 0:
                rows = json.loads(res.stdout)["result"]["instances"]
                match = next((r for r in rows if r["pid"] == proc.pid), None)
                if match and match.get("conversation_ids") == [sid] and match.get("terminal", "").startswith("tty"):
                    discovered = match
                    break
        assert proc.poll() is None, f"agy pid={proc.pid} exited early: {output[-300:]!r}"
        assert discovered is not None, f"agy pid={proc.pid} with {sid} not discovered in {project}"

        info = ps_info(proc.pid, include_identity=True)
        assert info is not None, f"missing ps info for {proc.pid}"
        assert os.path.basename(info["comm"]) in ("agy", "antigravity"), info
        assert info["ppid"] == os.getpid() and info["pgid"] == proc.pid, info
        assert info["tty"] == discovered["terminal"] and info["tty"].startswith("tty"), (info, discovered)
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


def last_done_planner_step(brain: Path, sid: str) -> int:
    transcript = brain / sid / ".system_generated/logs/transcript.jsonl"
    steps = [json.loads(line) for line in transcript.read_text(encoding="utf-8").splitlines() if line.strip()]
    assert steps, f"empty transcript for {sid}"
    last = steps[-1]
    assert last["type"] == "PLANNER_RESPONSE" and last["status"] == "DONE", last
    return int(last["step_index"])


def main() -> None:
    def _on_alarm(signum, frame):
        raise TimeoutError(f"antigravity process/instance_terminate exceeded {SCRIPT_DEADLINE_S}s deadline")

    signal.signal(signal.SIGALRM, _on_alarm)
    signal.alarm(SCRIPT_DEADLINE_S)
    try:
        with tempfile.TemporaryDirectory(prefix="harnctl-cu-ag-proc-") as tmp, _ReusableThreadingHTTPServer(("127.0.0.1", 0), DummyGeminiHandler) as srv:
            threading.Thread(target=srv.serve_forever, daemon=True).start()
            try:
                root = Path(tmp).resolve()
                home = root / "home"
                tmp_dir = root / "tmp"
                proj_a = root / "proj-a"
                proj_b = root / "proj-b"
                for d in (home, tmp_dir, proj_a, proj_b):
                    d.mkdir()
                (proj_a / "marker.txt").write_text("keep-unchanged\n", encoding="utf-8")
                (proj_b / "other.txt").write_text("keep-other\n", encoding="utf-8")

                trace_file = TRACE_ARG if TRACE_ARG is not None else root / "trace.jsonl"
                if not trace_file.exists():
                    trace_file.touch(mode=0o600)

                url = f"http://127.0.0.1:{srv.server_port}"
                env = {
                    "PATH": os.environ["PATH"],
                    "HOME": str(home),
                    "XDG_CONFIG_HOME": str(home),
                    "XDG_CACHE_HOME": str(home),
                    "TMPDIR": str(tmp_dir),
                    "BROWSER": "/usr/bin/false",
                    "TERM": "xterm-256color",
                    "GEMINI_API_KEY": "dummy-test-key",
                    "GOOGLE_GEMINI_BASE_URL": url,
                    "GEMINI_API_BASE_URL": url,
                    "HTTP_PROXY": "http://127.0.0.1:1",
                    "HTTPS_PROXY": "http://127.0.0.1:1",
                    "ALL_PROXY": "http://127.0.0.1:1",
                    "NO_PROXY": "127.0.0.1,localhost",
                }
                init_dummy_auth(env, home)

                # Seed two disposable sessions via ACP without trace credit.
                target_sid = json.loads(
                    subprocess.check_output(
                        [str(BINARY), "antigravity", "acp", "turn", "start", "--project", str(proj_a), "--text", f"TARGET_{secrets.token_hex(4)}"],
                        env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=30,
                    )
                )["result"]["session_id"]
                sibling_sid = json.loads(
                    subprocess.check_output(
                        [str(BINARY), "antigravity", "acp", "turn", "start", "--project", str(proj_a), "--text", f"SIBLING_{secrets.token_hex(4)}"],
                        env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=30,
                    )
                )["result"]["session_id"]
                assert target_sid != sibling_sid

                brain = home / ".gemini/antigravity-cli/brain"
                target_step = last_done_planner_step(brain, target_sid)
                _ = last_done_planner_step(brain, sibling_sid)

                target_proc = sibling_proc = fresh_proc = None
                target_master = sibling_master = fresh_master = -1
                target_info = sibling_info = fresh_info = None
                target_tracked: list[dict] = []
                sibling_tracked: list[dict] = []
                fresh_tracked: list[dict] = []
                try:
                    target_proc, target_master, target_info, target_row = start_agy_terminal(target_sid, proj_a, env)
                    sibling_proc, sibling_master, sibling_info, sibling_row = start_agy_terminal(sibling_sid, proj_a, env)
                    target_tracked = descendants_of(target_proc.pid, include_identity=True)
                    sibling_tracked = descendants_of(sibling_proc.pid, include_identity=True)

                    before_a = snapshot(proj_a)
                    before_b = snapshot(proj_b)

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
                            base = [
                                "--project", str(proj_a),
                                "--session", target_sid,
                                "--pid", str(target_proc.pid),
                                "--terminal", target_row["terminal"],
                                "--brain", str(brain),
                                "--expect-step", str(target_step),
                            ]
                            bad_cases = [
                                ["--project", str(proj_b), *base[2:]],
                                [*base[:2], "--session", sibling_sid, *base[4:]],
                                [*base[:4], "--pid", str(sibling_proc.pid), *base[6:]],
                                [*base[:6], "--terminal", sibling_row["terminal"], *base[8:]],
                                [*base[:10], "--expect-step", str(target_step + 1)],
                                [*base[:4], "--pid", str(non_tty.pid), *base[6:]],
                            ]
                            for bad in bad_cases:
                                res = subprocess.run(
                                    [str(BINARY), "antigravity", "process", "instance", "terminate", *bad],
                                    cwd=proj_a, env=env, stdin=subprocess.DEVNULL,
                                    capture_output=True, text=True, timeout=10,
                                )
                                assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout, res.stderr)
                        finally:
                            non_tty.terminate()
                            non_tty.wait(timeout=5)

                    assert target_proc.poll() is None and sibling_proc.poll() is None

                    # Terminate target by exact identity with trace enabled; drain PTY & reap promptly.
                    term_proc = subprocess.Popen(
                        [
                            str(BINARY), "antigravity", f"--trace={trace_file}",
                            "process", "instance", "terminate",
                            "--project", str(proj_a),
                            "--session", target_sid,
                            "--pid", str(target_proc.pid),
                            "--terminal", target_row["terminal"],
                            "--brain", str(brain),
                            "--expect-step", str(target_step),
                        ],
                        cwd=proj_a, env=env, stdin=subprocess.DEVNULL,
                        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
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
                        raise TimeoutError("harnctl antigravity process instance terminate timed out")
                    term_stdout, term_stderr = term_proc.communicate(timeout=5)
                    assert term_proc.returncode == 0, f"terminate failed rc={term_proc.returncode}: {term_stderr}"
                    payload = json.loads(term_stdout)
                    assert payload["meta"] == {
                        "harness": "antigravity",
                        "namespace": "process",
                        "binding": "instance.terminate",
                        "implementation": "process-signal",
                        "outcome": "confirmed",
                    }, payload
                    assert payload["result"] == {
                        "pid": target_proc.pid,
                        "session_id": target_sid,
                        "signal": "SIGTERM",
                        "exited": True,
                    }, payload

                    if target_rc is None:
                        target_rc = target_proc.wait(timeout=EXIT_TIMEOUT_S)
                    assert target_rc in (0, 143, -signal.SIGTERM), f"unexpected target exit code {target_rc}"
                    deadline = time.monotonic() + SETTLE_TIMEOUT_S
                    while time.monotonic() < deadline and (not is_gone(target_proc.pid) or pgid_alive(target_proc.pid)):
                        time.sleep(0.05)
                    assert is_gone(target_proc.pid), f"target pid {target_proc.pid} still present"
                    assert not pgid_alive(target_proc.pid), f"target pgid {target_proc.pid} still alive"
                    assert all(is_gone(d["pid"]) for d in target_tracked), target_tracked

                    # Re-running terminate on exited target fails closed.
                    retry_res = subprocess.run(
                        [
                            str(BINARY), "antigravity", "process", "instance", "terminate",
                            "--project", str(proj_a),
                            "--session", target_sid,
                            "--pid", str(target_proc.pid),
                            "--terminal", target_row["terminal"],
                            "--brain", str(brain),
                            "--expect-step", str(target_step),
                        ],
                        cwd=proj_a, env=env, stdin=subprocess.DEVNULL,
                        capture_output=True, text=True, timeout=10,
                    )
                    assert retry_res.returncode != 0 and not retry_res.stdout, retry_res

                    # Positive evidence that sibling survived untouched.
                    assert sibling_proc.poll() is None, "sibling exited when target was terminated"
                    sib_now = ps_info(sibling_proc.pid, include_identity=True)
                    assert sib_now is not None and sib_now["lstart"] == sibling_info["lstart"], (sib_now, sibling_info)

                    list_after = subprocess.run(
                        [str(BINARY), "antigravity", "process", "instance", "list", "--project", str(proj_a)],
                        cwd=proj_a, env=env, stdin=subprocess.DEVNULL,
                        capture_output=True, text=True, timeout=10, check=True,
                    )
                    insts_after = json.loads(list_after.stdout)["result"]["instances"]
                    assert [r["pid"] for r in insts_after] == [sibling_proc.pid], insts_after
                    assert insts_after[0]["conversation_ids"] == [sibling_sid], insts_after[0]

                    # Cleanly stop sibling via Ctrl+C or SIGTERM and verify fresh launch works.
                    cleanup_pty_process(sibling_proc, sibling_master, sibling_tracked, sibling_info)
                    sibling_proc = None
                    sibling_master = -1

                    fresh_proc, fresh_master, fresh_info, fresh_row = start_agy_terminal(target_sid, proj_a, env)
                    fresh_tracked = descendants_of(fresh_proc.pid, include_identity=True)
                    assert fresh_row["conversation_ids"] == [target_sid], fresh_row
                    cleanup_pty_process(fresh_proc, fresh_master, fresh_tracked, fresh_info)
                    fresh_proc = None
                    fresh_master = -1

                    assert snapshot(proj_a) == before_a, "proj_a modified"
                    assert snapshot(proj_b) == before_b, "proj_b modified"
                finally:
                    cleanup_pty_process(fresh_proc, fresh_master, fresh_tracked, fresh_info)
                    cleanup_pty_process(sibling_proc, sibling_master, sibling_tracked, sibling_info)
                    cleanup_pty_process(target_proc, target_master, target_tracked, target_info)
            finally:
                srv.shutdown()
    finally:
        signal.alarm(0)


if __name__ == "__main__":
    main()
