"""Cleanup check for codex cli exec child lifetime under single-PID SIGTERM and SIGKILL."""

MEMBERS = ["launch.exec"]

import json
import os
from pathlib import Path
import secrets
import shlex
import signal
import subprocess
import sys
import tempfile
import threading
import time

sys.dont_write_bytecode = True
REPO_ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO_ROOT / "conformance" / "codex"))
import codex_fixture as fx_mod

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE_ARG = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None

REQ1_TIMEOUT_S = 15.0
EXIT_TIMEOUT_S = 5.0
POST_RELEASE_OBSERVE_S = 2.0
NORMAL_TIMEOUT_S = 20.0
GATE_WAIT_TIMEOUT_S = 30.0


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
            pid = int(parts[0])
            ppid = int(parts[1])
            pgid = int(parts[2])
        except ValueError:
            continue
        rows.append(
            {
                "pid": pid,
                "ppid": ppid,
                "pgid": pgid,
                "stat": parts[3],
                "comm": parts[4].strip(),
            }
        )
    return rows


def descendants_of(root_pid: int) -> list[dict]:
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
        found.append(cur)
        queue.extend(by_ppid.get(cur["pid"], []))
    return found


def pgid_members(pgid: int) -> list[dict]:
    if pgid <= 1 or pgid == os.getpgid(0):
        return []
    return [row for row in process_table() if row["pgid"] == pgid]


def ps_info(pid: int) -> dict | None:
    res = subprocess.run(
        ["ps", "-p", str(pid), "-o", "pid=,ppid=,pgid=,stat=,comm="],
        capture_output=True,
        text=True,
        timeout=5,
    )
    out = res.stdout.strip()
    if res.returncode != 0 or not out:
        return None
    parts = out.split(None, 4)
    if len(parts) < 5:
        return None
    try:
        return {
            "pid": int(parts[0]),
            "ppid": int(parts[1]),
            "pgid": int(parts[2]),
            "stat": parts[3],
            "comm": parts[4].strip(),
        }
    except ValueError:
        return None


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


def reap_pid(pid: int) -> None:
    if pid <= 1 or pid == os.getpid() or is_gone(pid):
        return
    try:
        os.kill(pid, signal.SIGTERM)
    except ProcessLookupError:
        return
    deadline = time.monotonic() + 1.5
    while time.monotonic() < deadline:
        if is_gone(pid):
            return
        time.sleep(0.05)
    try:
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        return
    deadline = time.monotonic() + 0.5
    while time.monotonic() < deadline:
        if is_gone(pid):
            return
        time.sleep(0.05)


def cleanup_owned(proc: subprocess.Popen, tracked: list[dict], pgid: int) -> None:
    extra_desc = descendants_of(proc.pid)
    extra_pgid = pgid_members(pgid)
    if proc.poll() is None:
        proc.kill()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            pass
    for pipe in (proc.stdin, proc.stdout, proc.stderr):
        if pipe is not None and not pipe.closed:
            pipe.close()
    seen_pids: set[int] = set()
    for row in tracked + extra_desc + extra_pgid:
        pid = row["pid"]
        if pid in seen_pids:
            continue
        seen_pids.add(pid)
        reap_pid(pid)


def wait_for_codex_descendants(harnctl_pid: int, timeout: float = 5.0) -> list[dict]:
    deadline = time.monotonic() + timeout
    last: list[dict] = []
    while time.monotonic() < deadline:
        last = descendants_of(harnctl_pid)
        codex_kids = [p for p in last if "codex" in p["comm"].lower()]
        if codex_kids and all(not p["stat"].startswith("Z") for p in last):
            return last
        time.sleep(0.05)
    raise AssertionError(
        f"expected live non-zombie codex descendant for harnctl pid={harnctl_pid}, got={last}"
    )


def rollout_files(codex_home: Path) -> dict[Path, bytes]:
    files: dict[Path, bytes] = {}
    for sub in ("sessions", "archived_sessions"):
        d = codex_home / sub
        if d.exists():
            for p in d.rglob("*"):
                if p.is_file():
                    files[p.relative_to(codex_home)] = p.read_bytes()
    return files


def owned_survivors(tracked: list[dict], pgid: int) -> list[dict]:
    by_pid: dict[int, dict] = {}
    for p in tracked:
        info = ps_info(p["pid"])
        if info is not None and not is_gone(p["pid"]):
            by_pid[p["pid"]] = info
    for p in pgid_members(pgid):
        if not is_gone(p["pid"]):
            by_pid[p["pid"]] = p
    return list(by_pid.values())


class GatedExecResponder:
    """Loopback Responses responder that gates Request 1 and emits a marker-writing exec_command."""

    def __init__(self, marker_path: Path, marker_token: str, workdir: Path, final_text: str):
        self.marker_path = marker_path
        self.marker_token = marker_token
        self.workdir = workdir
        self.final_text = final_text
        self.req1_arrived = threading.Event()
        self.req2_arrived = threading.Event()
        self.release_req1 = threading.Event()
        self._lock = threading.Lock()
        self._count = 0

    def __call__(self, _captured):
        with self._lock:
            self._count += 1
            idx = self._count
        if idx == 1:
            self.req1_arrived.set()
            self.release_req1.wait(timeout=GATE_WAIT_TIMEOUT_S)
            shell_cmd = (
                f"/bin/sh -c {shlex.quote(f'printf %s {shlex.quote(self.marker_token)} > {shlex.quote(str(self.marker_path))}')}"
            )
            payload = {
                "cmd": shell_cmd,
                "workdir": str(self.workdir),
                "yield_time_ms": 1000,
            }
            return [
                fx_mod.ev_response_created("resp_local_1"),
                fx_mod.ev_function_call("call_marker_1", "exec_command", json.dumps(payload)),
                fx_mod.ev_completed("resp_local_1"),
            ]
        if idx == 2:
            self.req2_arrived.set()
        return fx_mod.text_response(
            self.final_text,
            response_id=f"resp_local_{idx}",
            item_id=f"msg_local_{idx}",
        )


def build_exec_cmd(trace_file: Path | None, project: Path, prompt: str) -> list[str]:
    cmd = [str(BINARY), "codex"]
    if trace_file is not None:
        cmd.append(f"--trace={trace_file}")
    cmd.extend(
        [
            "cli",
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "--sandbox",
            "workspace-write",
            "--cd",
            str(project),
            prompt,
        ]
    )
    return cmd


def verify_normal_case(trace_file: Path) -> None:
    marker_token = f"exec-normal-marker-{secrets.token_hex(6)}"
    responder: GatedExecResponder | None = None

    def dispatch(captured):
        assert responder is not None
        return responder(captured)

    with fx_mod.CodexFixture(responder=dispatch) as fx:
        marker_path = fx.project / "child_marker.txt"
        responder = GatedExecResponder(
            marker_path=marker_path,
            marker_token=marker_token,
            workdir=fx.project,
            final_text="exec-lifetime-normal-ok",
        )
        proc = subprocess.Popen(
            build_exec_cmd(trace_file, fx.project, "create marker normal probe"),
            cwd=fx.project,
            env=fx.env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            start_new_session=True,
        )
        tracked: list[dict] = []
        try:
            assert responder.req1_arrived.wait(timeout=REQ1_TIMEOUT_S), (
                "normal: req1 did not arrive at loopback gate"
            )
            tracked = wait_for_codex_descendants(proc.pid)
            assert proc.poll() is None, "normal: harnctl exited before gate release"

            responder.release_req1.set()
            stdout, stderr = proc.communicate(timeout=NORMAL_TIMEOUT_S)
            assert proc.returncode == 0, f"normal failed rc={proc.returncode}: stderr={stderr!r}"

            assert responder.req2_arrived.is_set() and len(fx.server.requests) == 2, (
                f"normal: expected 2 API turns, got {len(fx.server.requests)}"
            )
            tool_outs = fx.server.requests[1].function_call_outputs()
            assert "call_marker_1" in tool_outs, (
                f"normal: req2 missing function_call_output for call_marker_1: {tool_outs}"
            )
            assert marker_path.exists() and marker_path.read_text(encoding="utf-8") == marker_token, (
                f"normal: expected marker {marker_token!r} at {marker_path}"
            )

            doc = json.loads(stdout)
            assert doc["meta"] == {
                "harness": "codex",
                "namespace": "cli",
                "binding": "launch.exec",
                "implementation": "cli",
                "outcome": "dispatched",
            }, doc["meta"]
            assert doc["result"]["status"] == "completed", doc["result"]
            assert doc["result"]["text"] == "exec-lifetime-normal-ok", doc["result"]

            deadline = time.monotonic() + 2.0
            while owned_survivors(tracked, proc.pid) and time.monotonic() < deadline:
                time.sleep(0.05)
            survivors = owned_survivors(tracked, proc.pid)
            assert not survivors, f"normal: owned child lingered after exit: {survivors}"
            assert rollout_files(fx.codex_home) == {}, (
                f"normal: unexpected rollouts {rollout_files(fx.codex_home).keys()}"
            )
            assert not fx.server.unexpected_requests, (
                f"normal: unexpected requests {fx.server.unexpected_requests}"
            )
        finally:
            responder.release_req1.set()
            cleanup_owned(proc, tracked, proc.pid)


def verify_trace_receipts(trace_file: Path) -> None:
    entries = [
        json.loads(line)
        for line in trace_file.read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]
    matches = [
        e
        for e in entries
        if e.get("harness") == "codex"
        and e.get("namespace") == "cli"
        and e.get("binding") == "launch.exec"
        and e.get("implementation") == "cli"
        and e.get("outcome") == "dispatched"
    ]
    assert matches, f"missing expected launch.exec trace receipt in {entries}"


def verify_loss_case(sig: signal.Signals) -> None:
    """Verify single-PID harnctl death stops native codex child before gate release."""
    sig_name = sig.name
    marker_token = f"exec-{sig_name.lower()}-marker-{secrets.token_hex(6)}"
    responder: GatedExecResponder | None = None

    def dispatch(captured):
        assert responder is not None
        return responder(captured)

    with fx_mod.CodexFixture(responder=dispatch) as fx:
        marker_path = fx.project / "child_marker.txt"
        responder = GatedExecResponder(
            marker_path=marker_path,
            marker_token=marker_token,
            workdir=fx.project,
            final_text="unexpected-second-turn",
        )
        # Do not pass the shared trace file on killed invocations.
        proc = subprocess.Popen(
            build_exec_cmd(None, fx.project, f"create marker {sig_name.lower()} probe"),
            cwd=fx.project,
            env=fx.env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            start_new_session=True,
        )
        tracked: list[dict] = []
        try:
            assert responder.req1_arrived.wait(timeout=REQ1_TIMEOUT_S), (
                f"{sig_name}: req1 did not arrive at loopback gate"
            )
            tracked = wait_for_codex_descendants(proc.pid)
            assert proc.poll() is None, f"{sig_name}: harnctl exited before signal"

            # Signal ONLY harnctl's single PID (never killpg).
            os.kill(proc.pid, sig)

            try:
                rc = proc.wait(timeout=EXIT_TIMEOUT_S)
            except subprocess.TimeoutExpired as exc:
                alive = owned_survivors(tracked, proc.pid)
                raise AssertionError(
                    f"{sig_name}: harnctl pid={proc.pid} did not exit within {EXIT_TIMEOUT_S}s; "
                    f"owned={alive}"
                ) from exc

            if sig == signal.SIGKILL:
                assert rc == -signal.SIGKILL, f"{sig_name}: expected -9, got {rc}"
            else:
                assert rc != 0, f"{sig_name}: expected non-zero exit, got {rc}"

            # Native codex child must stop before releasing the loopback gate.
            deadline = time.monotonic() + EXIT_TIMEOUT_S
            while owned_survivors(tracked, proc.pid) and time.monotonic() < deadline:
                time.sleep(0.05)
            pre_survivors = owned_survivors(tracked, proc.pid)

            # Release req1 AFTER harnctl death and prove no marker execution or second turn occurs.
            responder.release_req1.set()
            req2_arrived = responder.req2_arrived.wait(timeout=POST_RELEASE_OBSERVE_S)
            post_survivors = owned_survivors(tracked, proc.pid)
            marker_exists = marker_path.exists()
            req_count = len(fx.server.requests)
            rollouts = rollout_files(fx.codex_home)

            problems: list[str] = []
            if pre_survivors:
                problems.append(
                    f"codex child survived harnctl exit before gate release: {pre_survivors}"
                )
            if marker_exists:
                problems.append(
                    f"marker file {marker_path.name} was written after gate release "
                    f"({marker_path.read_text(encoding='utf-8', errors='replace')!r})"
                )
            if req2_arrived or req_count > 1:
                problems.append(
                    f"second API turn continued after gate release "
                    f"(req_count={req_count}, req2_arrived={req2_arrived})"
                )
            if post_survivors:
                problems.append(f"owned process still alive post-release: {post_survivors}")
            if rollouts:
                problems.append(f"unexpected rollouts left behind: {sorted(rollouts)}")
            if problems:
                raise AssertionError(f"{sig_name}: " + "; ".join(problems))
        finally:
            responder.release_req1.set()
            cleanup_owned(proc, tracked, proc.pid)


def verify_fresh_after_loss() -> None:
    with fx_mod.CodexFixture(default_text="exec-lifetime-fresh-ok") as fx:
        res = subprocess.run(
            build_exec_cmd(None, fx.project, "fresh-after-loss-probe"),
            cwd=fx.project,
            env=fx.env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=NORMAL_TIMEOUT_S,
        )
        assert res.returncode == 0, res.stderr
        doc = json.loads(res.stdout)
        assert doc["result"]["status"] == "completed", doc["result"]
        assert doc["result"]["text"] == "exec-lifetime-fresh-ok", doc["result"]
        assert rollout_files(fx.codex_home) == {}
        assert not fx.server.unexpected_requests


def main() -> None:
    with tempfile.TemporaryDirectory(prefix="harnctl-cx-exec-trace-") as trace_tmp:
        trace_file = TRACE_ARG if TRACE_ARG is not None else Path(trace_tmp) / "trace.jsonl"
        if not trace_file.exists():
            trace_file.touch(mode=0o600)

        verify_normal_case(trace_file)
        verify_trace_receipts(trace_file)

        failures: list[str] = []
        for sig in (signal.SIGTERM, signal.SIGKILL):
            try:
                verify_loss_case(sig)
            except AssertionError as exc:
                failures.append(str(exc))

        if failures:
            raise AssertionError("codex cli exec single-PID lifetime checks failed:\n" + "\n".join(failures))

        verify_fresh_after_loss()


if __name__ == "__main__":
    main()
