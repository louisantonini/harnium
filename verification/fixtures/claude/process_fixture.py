"""Shared process inspection and owned-tree cleanup helpers for Claude verification."""

import os
import signal
import subprocess
import time


def _ps_field(pid: int, field: str) -> str:
    res = subprocess.run(["ps", "-p", str(pid), "-o", f"{field}="], capture_output=True, text=True, timeout=5)
    return res.stdout.strip() if res.returncode == 0 else ""


def ps_info(pid: int, *, include_identity: bool = False) -> dict | None:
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
    info = {
        "pid": int(parts[0]),
        "ppid": int(parts[1]),
        "pgid": int(parts[2]),
        "stat": parts[3],
        "comm": parts[4].strip(),
    }
    if include_identity:
        info["lstart"] = _ps_field(pid, "lstart")
        info["args"] = _ps_field(pid, "args")
    return info


def process_table() -> list[dict]:
    res = subprocess.run(["ps", "-axo", "pid=,ppid=,pgid=,stat=,comm="], capture_output=True, text=True, timeout=5)
    if res.returncode != 0:
        return []
    rows = []
    for line in res.stdout.splitlines():
        parts = line.split(None, 4)
        if len(parts) < 5:
            continue
        try:
            rows.append(
                {
                    "pid": int(parts[0]),
                    "ppid": int(parts[1]),
                    "pgid": int(parts[2]),
                    "stat": parts[3],
                    "comm": parts[4].strip(),
                }
            )
        except ValueError:
            continue
    return rows


def descendants_of(root_pid: int, *, include_identity: bool = False) -> list[dict]:
    by_ppid: dict[int, list[dict]] = {}
    for row in process_table():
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
        return False
    except ProcessLookupError:
        return ps_info(pid) is None
    except PermissionError:
        return False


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
        raise RuntimeError(f"refusing to signal process outside owned pgid {root_pgid}: {cur}")
    if expected.get("lstart") and cur.get("lstart") != expected["lstart"]:
        raise RuntimeError(f"refusing to signal PID-reused process {cur} (expected {expected['lstart']})")
    if cur["comm"] != expected["comm"] or cur.get("args") != expected.get("args"):
        raise RuntimeError(f"refusing to signal mismatched process {cur} (expected {expected})")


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


def collect_survivors(root_pid: int, tracked: list[dict]) -> list[dict]:
    seen = {root_pid}
    candidates = []
    for row in tracked + descendants_of(root_pid) + [r for r in process_table() if r["pgid"] == root_pid]:
        pid = row["pid"]
        if pid in seen:
            continue
        seen.add(pid)
        info = ps_info(pid, include_identity=True)
        if info is not None:
            candidates.append(info)
    return candidates


def cleanup_process_tree(proc: subprocess.Popen, tracked: list[dict]) -> None:
    extra = descendants_of(proc.pid, include_identity=True)
    if proc.poll() is None:
        try:
            os.killpg(proc.pid, signal.SIGTERM)
            proc.wait(timeout=3)
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.wait(timeout=3)
        except ProcessLookupError:
            pass
    seen: set[int] = set()
    for p in tracked + extra:
        pid = p["pid"]
        if pid in seen:
            continue
        seen.add(pid)
        reap_owned_pid(p, proc.pid)
    assert not pgid_alive(proc.pid), f"owned pgid {proc.pid} still alive after cleanup"


def terminate_owned_children(children: list[subprocess.Popen]) -> None:
    for child in children:
        if child.poll() is None:
            child.kill()
        for pipe in (child.stdin, child.stdout, child.stderr):
            if pipe is not None and not pipe.closed:
                pipe.close()
        if child.poll() is None:
            child.wait(timeout=3)
