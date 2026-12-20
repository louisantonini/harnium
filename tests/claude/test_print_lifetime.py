"""Targeted lifetime, descriptor, race, and non-pipe stdout checks for claude cli.print and cli.print.stream."""

import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[2]
BINARY = Path(os.environ.get("HARNCTL_BIN", ROOT / "target/debug/harnctl")).resolve(strict=True)
REVISION = json.loads((ROOT / "inventory/claude/target.json").read_text())["revision"]

MOCK_CLAUDE = f"""#!{sys.executable}
import json, os, signal, sys, time
from pathlib import Path

if sys.argv[1:] == ["--version"]:
    print(os.environ["CLAUDE_REVISION"] + " (Claude Code)")
    sys.exit(0)

state_dir = Path(os.environ["MOCK_STATE_DIR"])
mode = os.environ.get("MOCK_MODE", "ok")
is_stream = "stream-json" in sys.argv

# Record inherited open fds >= 3 without opening /dev/fd.
open_fds = []
for fd in range(3, 64):
    try:
        os.fstat(fd)
        open_fds.append(fd)
    except OSError:
        pass
(state_dir / f"fds_{{os.getpid()}}.json").write_text(json.dumps(open_fds))
(state_dir / f"pid_{{os.getpid()}}").write_text(str(os.getpid()))

if mode == "ignore_sigterm":
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    (state_dir / "ready").write_text(str(os.getpid()))
    time.sleep(20.0)
    (state_dir / "survived").write_text("bad")
    sys.exit(0)

if mode == "hold_stream_after_init":
    if is_stream:
        print(json.dumps({{"type": "system", "subtype": "init", "session_id": "s1"}}), flush=True)
    (state_dir / "ready").write_text(str(os.getpid()))
    time.sleep(20.0)
    (state_dir / "survived").write_text("bad")
    sys.exit(0)

if mode == "slow_ok":
    time.sleep(0.4)

if is_stream:
    print(json.dumps({{"type": "system", "subtype": "init", "session_id": "s1"}}), flush=True)
    print(json.dumps({{"type": "assistant", "message": {{"content": [{{"type": "text", "text": "mock-ok"}}]}}, "session_id": "s1"}}), flush=True)
    print(json.dumps({{"type": "result", "subtype": "success", "is_error": False, "result": "mock-ok", "session_id": "s1"}}), flush=True)
else:
    print(json.dumps({{"type": "result", "subtype": "success", "is_error": False, "result": "mock-ok", "session_id": "s1"}}), flush=True)
"""


def ps_alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    res = subprocess.run(["ps", "-p", str(pid), "-o", "stat="], capture_output=True, text=True)
    stat = res.stdout.strip()
    return res.returncode == 0 and bool(stat)


def reap_pid(pid: int) -> None:
    if not ps_alive(pid):
        return
    for sig in (signal.SIGTERM, signal.SIGKILL):
        try:
            os.kill(pid, sig)
        except ProcessLookupError:
            return
        deadline = time.monotonic() + 1.0
        while time.monotonic() < deadline:
            if not ps_alive(pid):
                return
            time.sleep(0.05)


class PrintLifetimeMockTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="harnctl-test-print-life-")
        self.root = Path(self.tmp.name).resolve()
        self.bin_dir = self.root / "bin"
        self.bin_dir.mkdir()
        self.state_dir = self.root / "state"
        self.state_dir.mkdir()
        self.fake = self.bin_dir / "claude"
        self.fake.write_text(MOCK_CLAUDE, encoding="utf-8")
        self.fake.chmod(0o700)
        self.base_env = {
            "PATH": f"{self.bin_dir}:{os.environ['PATH']}",
            "HOME": str(self.root),
            "TMPDIR": str(self.root),
            "CLAUDE_CONFIG_DIR": str(self.root / ".claude"),
            "CLAUDE_REVISION": REVISION,
            "MOCK_STATE_DIR": str(self.state_dir),
        }

    def tearDown(self):
        for p in self.state_dir.glob("pid_*"):
            try:
                reap_pid(int(p.read_text().strip()))
            except (ValueError, OSError):
                pass
        self.tmp.cleanup()

    def _wait_ready_pid(self, state_dir: Path | None = None, timeout: float = 5.0) -> int:
        target = (state_dir or self.state_dir) / "ready"
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if target.exists() and target.read_text().strip():
                return int(target.read_text().strip())
            time.sleep(0.02)
        self.fail("mock claude did not signal ready")

    def test_no_leaked_fds_and_non_pipe_stdout_succeeds(self):
        for mode_args in (["cli", "print", "hi"], ["cli", "print", "stream", "hi"]):
            # 1. Pipe stdout
            res_pipe = subprocess.run(
                [str(BINARY), "claude", *mode_args],
                cwd=self.root,
                env=self.base_env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=10,
            )
            self.assertEqual(res_pipe.returncode, 0, res_pipe.stderr)
            self.assertIn("mock-ok", res_pipe.stdout)

            # 2. Regular file stdout (must not falsely trigger stdout disconnect)
            out_file = self.root / f"out_{len(mode_args)}.txt"
            with out_file.open("w") as fh:
                res_file = subprocess.run(
                    [str(BINARY), "claude", *mode_args],
                    cwd=self.root,
                    env=self.base_env,
                    stdin=subprocess.DEVNULL,
                    stdout=fh,
                    stderr=subprocess.PIPE,
                    text=True,
                    timeout=10,
                )
            self.assertEqual(res_file.returncode, 0, res_file.stderr)
            self.assertIn("mock-ok", out_file.read_text())

            # 3. /dev/null stdout
            res_null = subprocess.run(
                [str(BINARY), "claude", *mode_args],
                cwd=self.root,
                env=self.base_env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
                text=True,
                timeout=10,
            )
            self.assertEqual(res_null.returncode, 0, res_null.stderr)

        fd_files = list(self.state_dir.glob("fds_*.json"))
        self.assertTrue(fd_files)
        for fd_file in fd_files:
            self.assertEqual(json.loads(fd_file.read_text()), [], f"leaked fds in {fd_file.name}")

    def test_mid_stream_stdout_disconnect_after_init_event(self):
        env = {**self.base_env, "MOCK_MODE": "hold_stream_after_init"}
        proc = subprocess.Popen(
            [str(BINARY), "claude", "cli", "print", "stream", "hi"],
            cwd=self.root,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        child_pid = None
        try:
            child_pid = self._wait_ready_pid()
            line = proc.stdout.readline()
            self.assertTrue(line, "expected first NDJSON event before disconnect")
            rec = json.loads(line)
            self.assertEqual(rec["meta"]["binding"], "cli.print.stream")
            self.assertEqual(rec["result"]["type"], "system")

            proc.stdout.close()
            rc = proc.wait(timeout=5.0)
            self.assertNotEqual(rc, 0)
            deadline = time.monotonic() + 5.0
            while ps_alive(child_pid) and time.monotonic() < deadline:
                time.sleep(0.05)
            self.assertFalse(ps_alive(child_pid), f"child {child_pid} survived mid-stream stdout close")
            self.assertFalse((self.state_dir / "survived").exists())
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5)
            if proc.stdout and not proc.stdout.closed:
                proc.stdout.close()
            if proc.stderr and not proc.stderr.closed:
                proc.stderr.close()
            if child_pid:
                reap_pid(child_pid)

    def test_escalates_when_child_ignores_sigterm(self):
        for mode_args in (["cli", "print", "hi"], ["cli", "print", "stream", "hi"]):
            for trigger in ("SIGTERM", "stdout_disconnect"):
                sub_state = self.root / f"state_{len(mode_args)}_{trigger}"
                sub_state.mkdir()
                env = {**self.base_env, "MOCK_STATE_DIR": str(sub_state), "MOCK_MODE": "ignore_sigterm"}
                proc = subprocess.Popen(
                    [str(BINARY), "claude", *mode_args],
                    cwd=self.root,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                )
                child_pid = None
                try:
                    child_pid = self._wait_ready_pid(sub_state)
                    if trigger == "SIGTERM":
                        os.kill(proc.pid, signal.SIGTERM)
                    else:
                        proc.stdout.close()
                    rc = proc.wait(timeout=6.0)
                    self.assertNotEqual(rc, 0)
                    deadline = time.monotonic() + 5.0
                    while ps_alive(child_pid) and time.monotonic() < deadline:
                        time.sleep(0.05)
                    self.assertFalse(ps_alive(child_pid), f"{mode_args} {trigger}: child ignored SIGTERM and survived")
                finally:
                    if proc.poll() is None:
                        proc.kill()
                        proc.wait(timeout=5)
                    for pipe in (proc.stdout, proc.stderr):
                        if pipe and not pipe.closed:
                            pipe.close()
                    if child_pid:
                        reap_pid(child_pid)

    def test_sigkill_to_harnctl_alone_stops_child(self):
        for mode_args in (["cli", "print", "hi"], ["cli", "print", "stream", "hi"]):
            sub_state = self.root / f"state_kill_{len(mode_args)}"
            sub_state.mkdir()
            env = {**self.base_env, "MOCK_STATE_DIR": str(sub_state), "MOCK_MODE": "hold_stream_after_init"}
            proc = subprocess.Popen(
                [str(BINARY), "claude", *mode_args],
                cwd=self.root,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            child_pid = None
            try:
                child_pid = self._wait_ready_pid(sub_state)
                os.kill(proc.pid, signal.SIGKILL)
                self.assertEqual(proc.wait(timeout=5.0), -signal.SIGKILL)
                deadline = time.monotonic() + 5.0
                while ps_alive(child_pid) and time.monotonic() < deadline:
                    time.sleep(0.05)
                self.assertFalse(ps_alive(child_pid), f"{mode_args}: child survived SIGKILL to harnctl")
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)
                for pipe in (proc.stdout, proc.stderr):
                    if pipe and not pipe.closed:
                        pipe.close()
                if child_pid:
                    reap_pid(child_pid)

    def test_concurrent_sibling_survives_target_sigkill(self):
        env_sib = {**self.base_env, "MOCK_MODE": "slow_ok"}
        sub_state = self.root / "state_sib_tgt"
        sub_state.mkdir()
        env_tgt = {**self.base_env, "MOCK_STATE_DIR": str(sub_state), "MOCK_MODE": "hold_stream_after_init"}

        sib = subprocess.Popen(
            [str(BINARY), "claude", "cli", "print", "hi"],
            cwd=self.root,
            env=env_sib,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        tgt = subprocess.Popen(
            [str(BINARY), "claude", "cli", "print", "hi"],
            cwd=self.root,
            env=env_tgt,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        tgt_child = None
        try:
            tgt_child = self._wait_ready_pid(sub_state)
            os.kill(tgt.pid, signal.SIGKILL)
            self.assertEqual(tgt.wait(timeout=5.0), -signal.SIGKILL)
            sib_out, sib_err = sib.communicate(timeout=10.0)
            self.assertEqual(sib.returncode, 0, sib_err)
            self.assertIn("mock-ok", sib_out)
        finally:
            for p in (sib, tgt):
                if p.poll() is None:
                    p.kill()
                    p.wait(timeout=5)
                for pipe in (p.stdout, p.stderr):
                    if pipe and not pipe.closed:
                        pipe.close()
            if tgt_child:
                reap_pid(tgt_child)


if __name__ == "__main__":
    unittest.main()
