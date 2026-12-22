"""Shared PTY/VT100 interactive launch helpers for Antigravity TUI checks."""
import codecs
import fcntl
import os
from pathlib import Path
import pty
import select
import signal
import struct
import subprocess
import termios
import time
import unicodedata

from verification.fixtures.antigravity.loopback_fixture import (
    HoldableGeminiServer,
    ps_info,
    terminate_pg,
    wait_for_exit,
    wait_pgid_gone,
)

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


def termios_winsz_const() -> int:
    return termios.TIOCSWINSZ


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


class PtySession:
    """Multi-turn interactive PTY session with VT100 tracking and owned-process cleanup."""

    def __init__(self, cmd: list[str | Path], *, cwd: Path, env: dict[str, str]) -> None:
        self.cmd = [str(c) for c in cmd]
        self.master, slave = pty.openpty()
        self.proc: subprocess.Popen | None = None
        self._accepted_trust = False
        self._closed = False
        try:
            fcntl.ioctl(slave, termios_winsz_const(), struct.pack("HHHH", PTY_ROWS, PTY_COLS, 0, 0))
            self.proc = subprocess.Popen(
                self.cmd,
                cwd=cwd,
                env=env,
                stdin=slave,
                stdout=slave,
                stderr=slave,
                start_new_session=True,
                close_fds=True,
            )
        except Exception:
            os.close(self.master)
            raise
        finally:
            os.close(slave)
        self.screen = VtScreen(PTY_ROWS, PTY_COLS)

    def alive(self) -> bool:
        return self.proc is not None and self.proc.poll() is None and ps_info(self.proc.pid) is not None

    def pump(self, duration: float = 0.1) -> None:
        if self._closed:
            return
        end = time.monotonic() + duration
        while True:
            rem = end - time.monotonic()
            if rem <= 0:
                break
            if not select.select([self.master], [], [], min(0.05, rem))[0]:
                continue
            try:
                data = os.read(self.master, 65536)
            except OSError:
                break
            if not data:
                break
            self.screen.feed(data)
            if b"\x1b[6n" in data:
                try:
                    os.write(self.master, b"\x1b[1;1R")
                except OSError:
                    pass

    def wait_for(self, tokens: tuple[str, ...], timeout: float = 12.0) -> bool:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            self.pump(0.1)
            txt = self.screen.text()
            if "trust this folder" in txt and not self._accepted_trust:
                self._accepted_trust = True
                self.pump(0.15)
                os.write(self.master, b"\r")
            if all(t in txt for t in tokens):
                return True
            if self.proc is not None and self.proc.poll() is not None:
                self.pump(0.2)
                return all(t in self.screen.text() for t in tokens)
        return False

    def send_line(self, text: str) -> None:
        os.write(self.master, text.encode("utf-8"))
        self.pump(0.15)
        os.write(self.master, b"\r")

    def close(self, *, graceful: bool = True, exit_timeout: float = 5.0) -> dict:
        if self._closed or self.proc is None:
            return {"pid": None, "returncode": None, "exited_gracefully": False}
        exited_gracefully = False
        try:
            if graceful and self.proc.poll() is None:
                try:
                    self.send_line("/exit")
                    deadline = time.monotonic() + exit_timeout
                    while time.monotonic() < deadline:
                        if self.proc.poll() is not None:
                            exited_gracefully = True
                            break
                        self.pump(0.1)
                except OSError:
                    pass
            if self.proc.poll() is None:
                terminate_pg(self.proc, signal.SIGTERM if graceful else signal.SIGKILL)
            wait_for_exit(self.proc.pid, timeout=5.0)
            wait_pgid_gone(self.proc.pid, timeout=5.0)
            return {
                "pid": self.proc.pid,
                "returncode": self.proc.poll(),
                "exited_gracefully": exited_gracefully,
            }
        finally:
            self._closed = True
            try:
                os.close(self.master)
            except OSError:
                pass
