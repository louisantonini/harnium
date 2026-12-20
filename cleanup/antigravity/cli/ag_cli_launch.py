"""Check CLI interactive launch and session controls in an isolated PTY with loopback Gemini and native parity."""
MEMBERS = [
    "launch.interactive",
    "launch.model",
    "launch.mode",
    "launch.effort",
    "launch.sandbox",
    "launch.log-file",
    "launch.prompt-interactive",
    "session.continue",
    "session.resume",
    "session.project.select",
]

import codecs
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
import time
import unicodedata

from filesystem_fixture import snapshot
from loopback_fixture import (
    HoldableGeminiServer,
    isolated_env,
    normalized_home_entries,
    ps_info,
    seed_gemini_cli_home,
    terminate_pg,
    wait_for_exit,
    wait_pgid_gone,
)

SCRIPT_DEADLINE_S = 160
PTY_ROWS = 36
PTY_COLS = 110


class VtScreen:
    """Minimal VT100/ANSI screen buffer so Ink cursor redraws coalesce in place."""

    def __init__(self, rows: int = PTY_ROWS, cols: int = PTY_COLS) -> None:
        self.rows = rows
        self.cols = cols
        self.grid: list[list[str]] = [[" "] * cols for _ in range(rows)]
        self.scrollback: list[str] = []
        self.row = 0
        self.col = 0
        self.saved = (0, 0)
        self.wrap_pending = False
        self._state = "ground"
        self._csi_buf = ""
        self._decoder = codecs.getincrementaldecoder("utf-8")("replace")

    def _lf(self) -> None:
        if self.row < self.rows - 1:
            self.row += 1
        else:
            self.scrollback.append("".join(self.grid.pop(0)).rstrip())
            self.grid.append([" "] * self.cols)

    def _flush_grid(self) -> None:
        lines = ["".join(r).rstrip() for r in self.grid]
        while lines and not lines[0]:
            lines.pop(0)
        while lines and not lines[-1]:
            lines.pop()
        if lines:
            self.scrollback.extend(lines)
        self.grid = [[" "] * self.cols for _ in range(self.rows)]

    def _put(self, ch: str) -> None:
        if unicodedata.combining(ch) or ch in ("\u200d", "\ufe0e", "\ufe0f"):
            return
        w = 2 if unicodedata.east_asian_width(ch) in ("W", "F") else 1
        if self.wrap_pending or (w == 2 and self.col == self.cols - 1):
            self.col = 0
            self._lf()
            self.wrap_pending = False
        self.grid[self.row][self.col] = ch
        if w == 2 and self.col + 1 < self.cols:
            self.grid[self.row][self.col + 1] = ""
        if self.col + w < self.cols:
            self.col += w
        else:
            self.col = self.cols - 1
            self.wrap_pending = True

    def _dispatch_csi(self, raw_params: str, final: str) -> None:
        if raw_params.startswith("?"):
            nums = [int(p) for p in raw_params[1:].split(";") if p.isdigit()]
            if final in ("h", "l") and any(n in (47, 1047, 1049) for n in nums):
                self._flush_grid()
                self.row, self.col = 0, 0
                self.wrap_pending = False
            return
        if any(not (c.isdigit() or c == ";") for c in raw_params):
            return
        parts = [int(p) if p else 0 for p in raw_params.split(";")] if raw_params else []
        p0 = parts[0] if parts else 0
        p1 = parts[1] if len(parts) > 1 else 0

        if final in ("A", "B", "C", "D", "E", "F", "G", "`", "H", "f", "d"):
            self.wrap_pending = False
        if final == "A":
            self.row = max(0, self.row - (p0 or 1))
        elif final == "B":
            self.row = min(self.rows - 1, self.row + (p0 or 1))
        elif final == "C":
            self.col = min(self.cols - 1, self.col + (p0 or 1))
        elif final == "D":
            self.col = max(0, self.col - (p0 or 1))
        elif final == "E":
            self.row = min(self.rows - 1, self.row + (p0 or 1))
            self.col = 0
        elif final == "F":
            self.row = max(0, self.row - (p0 or 1))
            self.col = 0
        elif final in ("G", "`"):
            self.col = min(self.cols - 1, max(0, (p0 or 1) - 1))
        elif final in ("H", "f"):
            self.row = min(self.rows - 1, max(0, (p0 or 1) - 1))
            self.col = min(self.cols - 1, max(0, (p1 or 1) - 1))
        elif final == "d":
            self.row = min(self.rows - 1, max(0, (p0 or 1) - 1))
        elif final == "K":
            if p0 == 0:
                self.grid[self.row][self.col :] = [" "] * (self.cols - self.col)
            elif p0 == 1:
                self.grid[self.row][: self.col + 1] = [" "] * (self.col + 1)
            elif p0 == 2:
                self.grid[self.row] = [" "] * self.cols
        elif final == "J":
            if p0 == 0:
                self.grid[self.row][self.col :] = [" "] * (self.cols - self.col)
                for r in range(self.row + 1, self.rows):
                    self.grid[r] = [" "] * self.cols
            elif p0 == 1:
                for r in range(self.row):
                    self.grid[r] = [" "] * self.cols
                self.grid[self.row][: self.col + 1] = [" "] * (self.col + 1)
            elif p0 in (2, 3):
                self._flush_grid()
        elif final == "X":
            n = min(self.cols - self.col, p0 or 1)
            self.grid[self.row][self.col : self.col + n] = [" "] * n
        elif final == "s":
            self.saved = (self.row, self.col)
        elif final == "u":
            self.row, self.col = self.saved
            self.wrap_pending = False

    def feed(self, data: bytes) -> None:
        for ch in self._decoder.decode(data, final=False):
            if self._state == "ground":
                if ch == "\x1b":
                    self._state = "esc"
                elif ch == "\r":
                    self.col = 0
                    self.wrap_pending = False
                elif ch in ("\n", "\x0b", "\x0c"):
                    self._lf()
                    self.wrap_pending = False
                elif ch == "\x08":
                    self.col = max(0, self.col - 1)
                    self.wrap_pending = False
                elif ch == "\t":
                    self.col = min(self.cols - 1, (self.col + 8) & ~7)
                    self.wrap_pending = False
                elif ord(ch) >= 0x20 and ord(ch) != 0x7F:
                    self._put(ch)
            elif self._state == "esc":
                if ch == "[":
                    self._state = "csi"
                    self._csi_buf = ""
                elif ch == "]":
                    self._state = "osc"
                elif ch == "7":
                    self.saved = (self.row, self.col)
                    self._state = "ground"
                elif ch == "8":
                    self.row, self.col = self.saved
                    self.wrap_pending = False
                    self._state = "ground"
                elif ch == "M":
                    if self.row > 0:
                        self.row -= 1
                    else:
                        self.grid.pop()
                        self.grid.insert(0, [" "] * self.cols)
                    self.wrap_pending = False
                    self._state = "ground"
                elif ch in " ()*+-./#":
                    self._state = "esc_inter"
                else:
                    self._state = "ground"
            elif self._state == "esc_inter":
                if not (0x20 <= ord(ch) <= 0x2F):
                    self._state = "ground"
            elif self._state == "osc":
                if ch == "\x07":
                    self._state = "ground"
                elif ch == "\x1b":
                    self._state = "osc_esc"
            elif self._state == "osc_esc":
                if ch in ("\\", "\x07"):
                    self._state = "ground"
                elif ch != "\x1b":
                    self._state = "osc"
            elif self._state == "csi":
                if ch == "\x1b":
                    self._state = "esc"
                elif 0x20 <= ord(ch) <= 0x3F:
                    self._csi_buf += ch
                elif 0x40 <= ord(ch) <= 0x7E:
                    self._dispatch_csi(self._csi_buf, ch)
                    self._state = "ground"
                elif ch == "\r":
                    self.col = 0
                    self.wrap_pending = False
                elif ch in ("\n", "\x0b", "\x0c"):
                    self._lf()
                    self.wrap_pending = False
                elif ch == "\x08":
                    self.col = max(0, self.col - 1)
                    self.wrap_pending = False

    def text(self) -> str:
        lines = list(self.scrollback) + ["".join(r).rstrip() for r in self.grid]
        while lines and not lines[-1]:
            lines.pop()
        return "\n".join(lines)


def run_tui(
    cmd: list[str | Path],
    *,
    cwd: Path,
    env: dict[str, str],
    srv: HoldableGeminiServer,
    type_prompt: str | None = None,
    expect_bytes: tuple[bytes, ...] = (b"? for shortcuts",),
    exit_mode: str = "sigterm",
    timeout: float = 12.0,
) -> tuple[str, list[tuple[str, dict | str]]]:
    req_start = srv.snapshot_len()
    expect_tokens = tuple(tok.decode("utf-8") for tok in expect_bytes)
    master, slave = pty.openpty()
    proc = None
    try:
        fcntl.ioctl(slave, termios_winsz_const(), struct.pack("HHHH", PTY_ROWS, PTY_COLS, 0, 0))
        proc = subprocess.Popen(
            [str(c) for c in cmd],
            cwd=cwd,
            env=env,
            stdin=slave,
            stdout=slave,
            stderr=slave,
            start_new_session=True,
        )
        os.close(slave)
        slave = -1

        screen = VtScreen(PTY_ROWS, PTY_COLS)
        trusted_sent = False
        prompt_sent = False
        exit_sent = False
        ready = False
        deadline = time.monotonic() + timeout

        while time.monotonic() < deadline:
            if select.select([master], [], [], 0.1)[0]:
                try:
                    chunk = os.read(master, 8192)
                except OSError:
                    if exit_sent:
                        ready = True
                    break
                if not chunk:
                    if exit_sent:
                        ready = True
                    break
                screen.feed(chunk)
                if b"\x1b[6n" in chunk:
                    try:
                        os.write(master, b"\x1b[1;1R")
                    except OSError:
                        pass
            elif proc.poll() is not None:
                if exit_sent:
                    ready = True
                break

            rendered = screen.text()
            if not trusted_sent and "trust this folder" in rendered:
                time.sleep(0.15)
                os.write(master, b"\r")
                trusted_sent = True
            if type_prompt and not prompt_sent and "Gemini API key" in rendered and "? for shortcuts" in rendered:
                time.sleep(0.15)
                os.write(master, (type_prompt + "\r").encode("utf-8"))
                prompt_sent = True
            if (
                "Gemini API key" in rendered
                and "? for shortcuts" in rendered
                and all(tok in rendered for tok in expect_tokens)
                and (not type_prompt or prompt_sent)
            ):
                if exit_mode == "exit":
                    if not exit_sent:
                        time.sleep(0.15)
                        os.write(master, b"/exit\r")
                        exit_sent = True
                    if proc.poll() is not None:
                        ready = True
                        break
                else:
                    ready = True
                    break

        if exit_mode != "exit":
            assert proc.poll() is None, (
                f"TUI {cmd} exited prematurely rc={proc.returncode}: "
                f"{screen.text()[-500:]}"
            )
            info = ps_info(proc.pid)
            assert info is not None and "antigravity" in info["command"], info
            assert info["ppid"] == os.getpid() and info["pgid"] == proc.pid, info

        if exit_mode == "exit":
            if proc.poll() is None:
                proc.wait(timeout=6)
            rc = proc.returncode
            assert rc == 0, f"expected clean /exit 0, got {rc}"
        elif exit_mode == "disconnect":
            os.close(master)
            master = -1
            rc = proc.wait(timeout=6)
            assert rc in (0, 1, 129, -signal.SIGHUP), rc
        elif exit_mode == "sigint":
            terminate_pg(proc, signal.SIGINT)
        elif exit_mode == "sigterm":
            terminate_pg(proc, signal.SIGTERM)
        elif exit_mode == "sigkill":
            terminate_pg(proc, signal.SIGKILL)
        else:
            raise ValueError(exit_mode)

        wait_for_exit(proc.pid)
        wait_pgid_gone(proc.pid)
        text = screen.text()
        assert ready, f"TUI readiness condition not met for {cmd}; tail={text[-600:]!r}"
        return text, srv.since(req_start)
    finally:
        if proc is not None:
            terminate_pg(proc, signal.SIGKILL)
        if slave >= 0:
            os.close(slave)
        if master >= 0:
            os.close(master)


def termios_winsz_const() -> int:
    import termios
    return termios.TIOCSWINSZ


def latest_cli_log(home: Path) -> str:
    logs = sorted((home / ".gemini" / "antigravity-cli" / "log").glob("cli-*.log"))
    assert logs, "expected native cli-*.log"
    return logs[-1].read_text(encoding="utf-8", errors="replace")


def main() -> None:
    def _on_alarm(signum, frame):
        raise TimeoutError(f"ag_cli_launch exceeded {SCRIPT_DEADLINE_S}s deadline")

    signal.signal(signal.SIGALRM, _on_alarm)
    signal.alarm(SCRIPT_DEADLINE_S)
    try:
        binary = Path(sys.argv[1]).resolve(strict=True)
        trace_path = Path(sys.argv[2]).resolve()
        cli = [binary, "antigravity", f"--trace={trace_path}", "cli", "launch"]
        setup_cli = [binary, "antigravity", "cli", "launch"]

        with (
            tempfile.TemporaryDirectory(prefix="harnctl-cu-launch-") as work,
            HoldableGeminiServer(response_text="TUI_LOOPBACK_OK") as srv,
        ):
            root = Path(work).resolve()
            home_wrapped = root / "home_wrapped"
            home_native = root / "home_native"
            tmp = root / "tmp"
            project = root / "project"
            for d in (home_wrapped, home_native, tmp, project):
                d.mkdir()
            (project / "marker.txt").write_text("keep-unchanged\n", encoding="utf-8")
            seed_gemini_cli_home(home_wrapped)
            seed_gemini_cli_home(home_native)

            env_wrapped = isolated_env(home_wrapped, tmp, base_url=srv.url, term="xterm-256color")
            env_native = isolated_env(home_native, tmp, base_url=srv.url, term="xterm-256color")
            before_project = snapshot(project)

            # 1. Bare native vs wrapped interactive launch + normal /exit, SIGINT, SIGTERM, SIGKILL, disconnect.
            _, nat_reqs = run_tui(["agy"], cwd=project, env=env_native, srv=srv, exit_mode="exit")
            assert nat_reqs == [], nat_reqs
            for mode in ("exit", "sigint", "sigterm", "sigkill", "disconnect"):
                _, reqs = run_tui(cli, cwd=project, env=env_wrapped, srv=srv, exit_mode=mode)
                assert reqs == [], reqs
            wrapped_home = normalized_home_entries(home_wrapped)
            native_home = normalized_home_entries(home_native)
            assert wrapped_home == native_home, (
                f"home write mismatch: extra={sorted(wrapped_home - native_home)} missing={sorted(native_home - wrapped_home)}"
            )

            # 2. launch.model alone (observed in loopback HTTP path + TUI) + fresh non-leak check.
            out_model, reqs_model = run_tui(
                [*cli, "--model", "gemini-4-hydrogen"],
                cwd=project,
                env=env_wrapped,
                srv=srv,
                type_prompt="MODEL_PROBE",
                expect_bytes=(b"Gemini 4 Hydrogen", b"TUI_LOOPBACK_OK"),
                exit_mode="exit",
            )
            assert any("/v1beta/models/gemini-4-hydrogen:" in p for p, _ in reqs_model), reqs_model
            assert "Gemini 4 Hydrogen" in out_model
            _, reqs_after_model = run_tui(
                setup_cli,
                cwd=project,
                env=env_wrapped,
                srv=srv,
                type_prompt="AFTER_MODEL",
                expect_bytes=(b"TUI_LOOPBACK_OK",),
                exit_mode="sigterm",
            )
            assert any("/v1beta/models/gemini-3.1-pro-preview:" in p for p, _ in reqs_after_model), reqs_after_model
            assert not any("gemini-4-hydrogen" in p for p, _ in reqs_after_model), reqs_after_model

            # 3. launch.mode alone (observed in TUI) + fresh non-leak check.
            out_mode, _ = run_tui(
                [*cli, "--mode", "plan"],
                cwd=project,
                env=env_wrapped,
                srv=srv,
                expect_bytes=(b"Plan mode: research & plan only",),
                exit_mode="sigterm",
            )
            assert "Plan mode: research & plan only" in out_mode
            out_after_mode, _ = run_tui(setup_cli, cwd=project, env=env_wrapped, srv=srv, exit_mode="sigkill")
            assert "Plan mode: research & plan only" not in out_after_mode

            # 4. launch.effort alone (observed in loopback thinkingBudget == -1 + TUI) + fresh non-leak check.
            out_effort, reqs_effort = run_tui(
                [*cli, "--effort", "high"],
                cwd=project,
                env=env_wrapped,
                srv=srv,
                type_prompt="EFFORT_PROBE",
                expect_bytes=(b"high", b"TUI_LOOPBACK_OK"),
                exit_mode="sigkill",
            )
            main_reqs = [b for p, b in reqs_effort if "flash-lite" not in p and isinstance(b, dict)]
            assert main_reqs and main_reqs[-1]["generationConfig"]["thinkingConfig"]["thinkingBudget"] == -1, main_reqs
            assert "· high" in out_effort
            _, reqs_after_effort = run_tui(
                setup_cli,
                cwd=project,
                env=env_wrapped,
                srv=srv,
                type_prompt="AFTER_EFFORT",
                expect_bytes=(b"TUI_LOOPBACK_OK",),
                exit_mode="sigterm",
            )
            after_main = [b for p, b in reqs_after_effort if "flash-lite" not in p and isinstance(b, dict)]
            assert after_main and after_main[-1]["generationConfig"]["thinkingConfig"]["thinkingBudget"] == 1024, after_main

            # 5. launch.sandbox alone (observed in native CLI log + settings.json unmutated) + fresh non-leak check.
            settings_before = (home_wrapped / ".gemini" / "antigravity-cli" / "settings.json").read_bytes()
            run_tui([*cli, "--sandbox"], cwd=project, env=env_wrapped, srv=srv, exit_mode="sigterm")
            assert "--sandbox: enabling terminal sandbox for this session" in latest_cli_log(home_wrapped)
            assert (home_wrapped / ".gemini" / "antigravity-cli" / "settings.json").read_bytes() == settings_before
            run_tui(setup_cli, cwd=project, env=env_wrapped, srv=srv, exit_mode="sigterm")
            assert "--sandbox: enabling terminal sandbox" not in latest_cli_log(home_wrapped)

            # 6. launch.log-file alone (created + populated) + fresh non-leak check.
            explicit_log = root / "explicit-launch.log"
            run_tui([*cli, "--log-file", str(explicit_log)], cwd=project, env=env_wrapped, srv=srv, exit_mode="sigterm")
            assert explicit_log.is_file() and "CLI startup completed" in explicit_log.read_text(encoding="utf-8", errors="replace")
            explicit_log.unlink()
            run_tui(setup_cli, cwd=project, env=env_wrapped, srv=srv, exit_mode="sigterm")
            assert not explicit_log.exists()

            # 7. launch.prompt-interactive alone + fresh bare launch sends 0 requests.
            out_pi, reqs_pi = run_tui(
                [*cli, "--prompt-interactive", "PROMPT_INTERACTIVE_PROBE"],
                cwd=project,
                env=env_wrapped,
                srv=srv,
                expect_bytes=(b"PROMPT_INTERACTIVE_PROBE", b"TUI_LOOPBACK_OK"),
                exit_mode="sigterm",
            )
            assert any("PROMPT_INTERACTIVE_PROBE" in json.dumps(b) for _, b in reqs_pi), reqs_pi
            assert "TUI_LOOPBACK_OK" in out_pi
            _, reqs_after_pi = run_tui(setup_cli, cwd=project, env=env_wrapped, srv=srv, exit_mode="sigterm")
            assert reqs_after_pi == [], reqs_after_pi

            # 8. session.continue & session.resume (seed two conversations without trace credit).
            cid1 = json.loads(
                subprocess.check_output(
                    ["agy", "--print=SEED_FIRST_CONV", "--output-format=json", "--print-timeout=15s"],
                    cwd=project,
                    env=env_wrapped,
                    stdin=subprocess.DEVNULL,
                    text=True,
                    timeout=20,
                )
            )["conversation_id"]
            time.sleep(0.05)
            cid2 = json.loads(
                subprocess.check_output(
                    ["agy", "--print=SEED_SECOND_CONV", "--output-format=json", "--print-timeout=15s"],
                    cwd=project,
                    env=env_wrapped,
                    stdin=subprocess.DEVNULL,
                    text=True,
                    timeout=20,
                )
            )["conversation_id"]
            conv_dir = home_wrapped / ".gemini" / "antigravity-cli" / "conversations"
            db1_before = (conv_dir / f"{cid1}.db").read_bytes()

            out_cont, _ = run_tui(
                [*cli, "--continue"],
                cwd=project,
                env=env_wrapped,
                srv=srv,
                expect_bytes=(b"SEED_SECOND_CONV",),
                exit_mode="sigterm",
            )
            assert "SEED_SECOND_CONV" in out_cont
            assert (conv_dir / f"{cid1}.db").read_bytes() == db1_before, "continue mutated earlier conversation"

            db2_before = (conv_dir / f"{cid2}.db").read_bytes()
            out_res, _ = run_tui(
                [*cli, "--resume", cid1],
                cwd=project,
                env=env_wrapped,
                srv=srv,
                expect_bytes=(b"SEED_FIRST_CONV",),
                exit_mode="sigterm",
            )
            assert "SEED_FIRST_CONV" in out_res
            assert (conv_dir / f"{cid2}.db").read_bytes() == db2_before, "resume mutated sibling conversation"

            # 9. session.project.select alone + fresh default-cli-project restoration.
            proj_alpha = home_wrapped / ".gemini" / "config" / "projects" / "proj-alpha.json"
            proj_alpha.write_text(json.dumps({"id": "proj-alpha", "name": "Alpha Project", "projectResources": {}}), encoding="utf-8")
            run_tui([*cli, "--project", "proj-alpha"], cwd=project, env=env_wrapped, srv=srv, exit_mode="sigterm")
            alpha_log = latest_cli_log(home_wrapped)
            assert "Backend project ID updated dynamically to: proj-alpha" in alpha_log, alpha_log
            run_tui(setup_cli, cwd=project, env=env_wrapped, srv=srv, exit_mode="sigterm")
            assert "Backend project ID updated dynamically to: default-cli-project" in latest_cli_log(home_wrapped)

            assert snapshot(project) == before_project
            assert not list(tmp.glob("harnctl-*"))

            # Verify individual trace receipts without bundled controls.
            records = [json.loads(line) for line in trace_path.read_text(encoding="utf-8").splitlines() if line.strip()]
            for expected_controls in (
                [],
                ["launch.model"],
                ["launch.mode"],
                ["launch.effort"],
                ["launch.sandbox"],
                ["launch.log-file"],
                ["launch.prompt-interactive"],
                ["session.continue"],
                ["session.resume"],
                ["session.project.select"],
            ):
                assert any(
                    r.get("binding") == "launch.interactive"
                    and r.get("outcome") == "handoff_requested"
                    and r.get("controls") == expected_controls
                    for r in records
                ), (expected_controls, records)
    finally:
        signal.alarm(0)


if __name__ == "__main__":
    main()
