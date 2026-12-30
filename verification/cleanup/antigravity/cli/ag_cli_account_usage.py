"""Check authenticated read-only CLI account usage query, native parity, and teardown."""
MEMBERS = ["account.usage"]
REQUIRES = ["account"]

import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time

from verification.fixtures.filesystem_fixture import snapshot
from verification.fixtures.antigravity.loopback_fixture import descendants_of, wait_for_exit

SCRIPT_DEADLINE_S = 90


def _parse_native_usage(raw: str) -> list[dict]:
    rows = []
    for line in raw.splitlines():
        if not line.strip():
            continue
        fields = line.split("\t")
        if len(fields) != 4:
            raise AssertionError(f"unexpected native usage field count: {len(fields)}")
        group, window, remaining, reset_at = fields
        if not remaining.endswith("%"):
            raise AssertionError("missing percent suffix in native usage")
        percent = int(remaining[:-1])
        if not (0 <= percent <= 100 and group and window):
            raise AssertionError("invalid native usage row bounds")
        rows.append(
            {
                "group": group,
                "window": window,
                "remaining_percent": percent,
                "reset_at": reset_at or None,
            }
        )
    assert rows, "expected non-empty native usage rows"
    return rows


def _find_usage_child(proc: subprocess.Popen, timeout: float = 4.0) -> int | None:
    deadline = time.monotonic() + timeout
    while proc.poll() is None and time.monotonic() < deadline:
        for row in descendants_of(proc.pid):
            if "usage" in row["command"]:
                return row["pid"]
        time.sleep(0.01)
    return None


def main() -> None:
    def _on_alarm(signum, frame):
        raise TimeoutError(f"ag_cli_account_usage exceeded {SCRIPT_DEADLINE_S}s deadline")

    signal.signal(signal.SIGALRM, _on_alarm)
    signal.alarm(SCRIPT_DEADLINE_S)
    try:
        binary = Path(sys.argv[1]).resolve(strict=True)
        trace_path = Path(sys.argv[2]).resolve()
        cli = [binary, "antigravity", f"--trace={trace_path}", "cli", "usage"]
        untraced_cli = [binary, "antigravity", "cli", "usage"]

        with tempfile.TemporaryDirectory(prefix="harnctl-cu-usage-") as work:
            root = Path(work).resolve()
            project = root / "project"
            tmp = root / "tmp"
            project.mkdir()
            tmp.mkdir()
            (project / "marker.txt").write_text("keep-unchanged\n", encoding="utf-8")
            before_project = snapshot(project)

            env = dict(os.environ, TMPDIR=str(tmp), BROWSER="/usr/bin/false")

            # Unexpected arguments must fail without stdout or reaching native agy.
            for bad_flag in ("--json", "--unknown"):
                bad = subprocess.run(
                    [*cli, bad_flag],
                    cwd=project,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    text=True,
                    timeout=10,
                )
                assert bad.returncode != 0 and not bad.stdout, f"unexpected output for {bad_flag}"

            # Direct native vs wrapped read-only comparison.
            nat = subprocess.run(
                ["agy", "usage"],
                cwd=project,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=25,
                check=True,
            )
            nat_rows = _parse_native_usage(nat.stdout)

            wrp = subprocess.run(
                cli,
                cwd=project,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=25,
                check=True,
            )
            doc = json.loads(wrp.stdout)
            meta = doc.get("meta", {})
            assert meta.get("binding") == "account.usage", meta
            assert meta.get("outcome") == "observed", meta
            limits = doc["result"]["limits"]
            assert len(limits) == len(nat_rows), f"row count mismatch: {len(limits)} != {len(nat_rows)}"
            for row, nat_row in zip(limits, nat_rows):
                assert row["group"] == nat_row["group"]
                assert row["window"] == nat_row["window"]
                assert 0 <= row["remaining_percent"] <= 100
                assert abs(row["remaining_percent"] - nat_row["remaining_percent"]) <= 1

            # Repeat read-only call remains clean and consistent.
            wrp_repeat = subprocess.run(
                cli,
                cwd=project,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=25,
                check=True,
            )
            repeat_limits = json.loads(wrp_repeat.stdout)["result"]["limits"]
            assert [(r["group"], r["window"]) for r in repeat_limits] == [
                (r["group"], r["window"]) for r in limits
            ]

            # Abrupt termination & stdout disconnect must leave no surviving child or temp residue.
            for mode in ("SIGTERM", "SIGKILL", "disconnect"):
                child_pid = None
                with subprocess.Popen(
                    untraced_cli,
                    cwd=project,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                ) as proc:
                    try:
                        child_pid = _find_usage_child(proc, timeout=5.0)
                        if mode == "SIGTERM":
                            if proc.poll() is None:
                                proc.send_signal(signal.SIGTERM)
                            rc = proc.wait(timeout=15)
                            assert rc in (0, -signal.SIGTERM), rc
                        elif mode == "SIGKILL":
                            if proc.poll() is None:
                                proc.send_signal(signal.SIGKILL)
                            rc = proc.wait(timeout=15)
                            assert rc in (0, -signal.SIGKILL), rc
                        else:
                            assert proc.stdout is not None
                            proc.stdout.close()
                            rc = proc.wait(timeout=15)
                            assert rc in (0, 1, 101, -signal.SIGPIPE), rc
                    finally:
                        if proc.poll() is None:
                            proc.kill()
                            proc.wait(timeout=5)
                wait_for_exit(proc.pid)
                if child_pid is not None:
                    wait_for_exit(child_pid)

            assert snapshot(project) == before_project
            assert not list(tmp.iterdir()), f"unexpected temp entries: {[p.name for p in tmp.iterdir()]}"
    finally:
        signal.alarm(0)


if __name__ == "__main__":
    main()
