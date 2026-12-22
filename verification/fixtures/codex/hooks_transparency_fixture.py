"""Scoped fixture helpers for Codex interactive hook transparency checks."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import tempfile
import time

import verification.fixtures.codex.codex_fixture as fx_mod
import verification.fixtures.codex.temp_hooks_fixture as th_mod

TUI_OK = "transparency-tui-ok"
PERMS_RE = re.compile(r"`sandbox_mode` is `([^`]+)`.*?Approval policy is currently (\S+?)\.", re.S)
EXPECTED_BASE_SEQ = ["base_ss_1", "base_ss_2", "base_ups"]
BASE_HOOKS = (
    ("base_ss1", "SessionStart", "session-start", "BASE_SS1", "base_ss_1"),
    ("base_ss2", "SessionStart", "session-start", "BASE_SS2", "base_ss_2"),
    ("base_ups", "UserPromptSubmit", "user-prompt-submit", "BASE_UPS", "base_ups"),
)


def hook_seq(dev_texts: list[str], markers: dict[str, str]) -> list[str]:
    """Return logical hook names in exact developer-message order and multiplicity."""
    seq: list[str] = []
    for text in dev_texts:
        hits = []
        for marker, name in markers.items():
            start = 0
            while (idx := text.find(marker, start)) != -1:
                hits.append((idx, name))
                start = idx + len(marker)
        seq.extend(name for _, name in sorted(hits))
    return seq


def _read_daemon_pid(codex_home: Path) -> int | None:
    """Read the fixture-owned managed daemon PID from CODEX_HOME if present."""
    pid_file = codex_home / "app-server-daemon" / "daemon.pid"
    if not pid_file.exists():
        return None
    try:
        pid = json.loads(pid_file.read_text(encoding="utf-8")).get("pid")
    except (OSError, json.JSONDecodeError):
        return None
    return pid if isinstance(pid, int) and pid > 1 else None


def _pid_alive(pid: int) -> bool:
    """Return True if a process with pid currently exists."""
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


def _pid_command(pid: int) -> str | None:
    """Return the command line for a single PID, or None if already exited."""
    res = subprocess.run(["ps", "-p", str(pid), "-o", "command="], capture_output=True, text=True, check=False)
    if res.returncode != 0:
        return None
    cmd = res.stdout.strip()
    return cmd or None


def find_fixture_daemon_pids(codex_home: Path, *, recorded_pid: int | None = None) -> list[int]:
    """List live PIDs belonging strictly to this fixture's isolated CODEX_HOME."""
    resolved_home = str(codex_home.resolve())
    pkg_prefix = f"{resolved_home}/packages/"
    pids: set[int] = set()
    rows = subprocess.check_output(["ps", "-Ao", "pid=,command="], text=True)
    for row in rows.splitlines():
        fields = row.split(None, 1)
        if len(fields) != 2:
            continue
        pid_s, command = fields
        if command.startswith(pkg_prefix):
            pids.add(int(pid_s))
    if recorded_pid is not None and _pid_alive(recorded_pid):
        cmd = _pid_command(recorded_pid)
        if cmd is not None and resolved_home in cmd:
            pids.add(recorded_pid)
    return sorted(pids)


def _wait_pids_exit(pids: list[int], timeout: float) -> list[int]:
    """Wait boundedly for pids to exit and return any still alive."""
    deadline = time.monotonic() + timeout
    remaining = [pid for pid in pids if _pid_alive(pid)]
    while remaining and time.monotonic() < deadline:
        time.sleep(0.05)
        remaining = [pid for pid in remaining if _pid_alive(pid)]
    return remaining


def cleanup_managed_daemon(fx: th_mod.TempHooksFixture, *, recorded_pid: int | None = None) -> list[int]:
    """Stop and clean up only the managed daemon and updater owned by this fixture."""
    daemon_pid = recorded_pid if recorded_pid is not None else _read_daemon_pid(fx.codex_home)
    has_daemon_state = (
        daemon_pid is not None
        or (fx.codex_home / "app-server-control").exists()
        or (fx.codex_home / "app-server-daemon").exists()
    )
    if has_daemon_state:
        try:
            fx.fx.run_cmd(["codex", "app-server", "daemon", "stop"], timeout=10)
        except (subprocess.SubprocessError, OSError):
            pass
    stragglers = find_fixture_daemon_pids(fx.codex_home, recorded_pid=daemon_pid)
    for pid in stragglers:
        try:
            os.kill(pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
    stragglers = _wait_pids_exit(stragglers, timeout=2.0)
    for pid in stragglers:
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    if stragglers:
        stragglers = _wait_pids_exit(stragglers, timeout=1.0)
    return find_fixture_daemon_pids(fx.codex_home, recorded_pid=daemon_pid)


@contextmanager
def isolated_hooks_fixture(*, short_tmp: bool = False):
    """Start TempHooksFixture with optional /tmp root and guaranteed isolated daemon cleanup."""
    prev_tmp = tempfile.tempdir
    if short_tmp:
        tempfile.tempdir = "/tmp"
    try:
        fx = th_mod.TempHooksFixture(default_text=TUI_OK)
        fx.start()
    finally:
        if short_tmp:
            tempfile.tempdir = prev_tmp
    try:
        yield fx
    finally:
        try:
            cleanup_managed_daemon(fx)
        finally:
            fx.close()


def _append_parent_recorder(script: Path, label: str, parent_log: Path) -> None:
    """Append a bounded ancestor probe to a fixture hook script to record its Codex parent mode."""
    snippet = f"""
import os as _os
import subprocess as _subprocess

_pid = _os.getppid()
_codex_pid = None
_codex_exe = None
_managed_daemon = False
for _ in range(8):
    if _pid <= 1:
        break
    _row = _subprocess.check_output(["ps", "-p", str(_pid), "-o", "ppid=,command="], text=True).strip()
    _ppid_s, _cmdline = _row.split(None, 1)
    _exe = Path(_cmdline.split()[0]).name
    if _exe == "codex":
        _codex_pid = _pid
        _codex_exe = _exe
        _managed_daemon = "--managed-daemon" in _cmdline.split()
        break
    _pid = int(_ppid_s)
with Path({json.dumps(str(parent_log))}).open("a", encoding="utf-8") as _out:
    _out.write(json.dumps({{
        "label": {json.dumps(label)},
        "codex_pid": _codex_pid,
        "codex_exe": _codex_exe,
        "managed_daemon": _managed_daemon,
    }}) + "\\n")
"""
    script.write_text(script.read_text(encoding="utf-8") + snippet, encoding="utf-8")


def setup_trusted_base_hooks(
    fx: th_mod.TempHooksFixture,
    binary: Path,
    *,
    record_parents: bool = False,
) -> tuple[dict[str, str], list[Path], dict[str, Path]]:
    """Register and trust the three baseline hooks in fx.codex_home for fx.proj_a."""
    markers: dict[str, str] = {}
    base_logs: list[Path] = []
    parent_logs: dict[str, Path] = {}
    for slug, event, subcmd, prefix, label in BASE_HOOKS:
        script, cmd, log, marker = fx.make_hook(slug, event, prefix, expected_cwd=fx.proj_a)
        if record_parents:
            p_log = fx.hook_dir / f"{slug}_parent.jsonl"
            _append_parent_recorder(script, label, p_log)
            parent_logs[label] = p_log
        res = fx.run_cli(binary, [
            "codex", "app-server", "hooks", subcmd, "--codex-home", str(fx.codex_home),
            "--project", str(fx.proj_a), "--command", cmd, "--trust",
        ])
        assert res.returncode == 0, res.stderr
        markers[marker] = label
        base_logs.append(log)
    fx.baseline_config_bytes = fx.config_path.read_bytes()
    return markers, base_logs, parent_logs


def run_launch_probe(
    binary: Path,
    codex_bin: Path,
    trace: Path,
    prompt: str,
    extra_tag: str,
    *,
    wrapped: bool,
    no_daemon: bool,
    record_parents: bool = False,
) -> dict:
    """Run one isolated native or harnctl-wrapped interactive Codex PTY session."""
    with isolated_hooks_fixture(short_tmp=not no_daemon) as fx:
        markers, base_logs, parent_logs = setup_trusted_base_hooks(fx, binary, record_parents=record_parents)

        extra_log, extra_marker = None, None
        target, args = codex_bin, ["--no-daemon", "--no-alt-screen"] if no_daemon else ["--no-alt-screen"]
        if wrapped:
            _, extra_cmd, extra_log, extra_marker = fx.make_hook(
                "extra_ss", "SessionStart", extra_tag, expected_cwd=fx.proj_a
            )
            markers[extra_marker] = "extra_ss"
            target = binary
            args = [
                "codex", f"--trace={trace}", "cli", "launch",
                "--on", "SessionStart", extra_cmd, "--trust-hooks", "--", *args,
            ]

        banner = f"OpenAI Codex (v{fx_mod.REVISION})"
        send_when_seen = (
            (banner.encode(), (prompt.encode(), b"\r"))
            if no_daemon
            else (b"Ask Codex to do anything", (*([b""] * 7), prompt.encode(), b"\r"))
        )
        clean, alive, _ = fx.run_pty_launch(
            target, args, cwd=fx.proj_a, expect_bytes=(banner.encode(), TUI_OK.encode()),
            send_when_seen=send_when_seen, wait_for_requests=1, timeout=20.0,
        )
        daemon_pid = _read_daemon_pid(fx.codex_home)
        daemon_socket_present = (fx.codex_home / "app-server-control" / "app-server-control.sock").is_socket()
        remaining_daemons = cleanup_managed_daemon(fx, recorded_pid=daemon_pid)
        assert not remaining_daemons, f"fixture daemon processes survived cleanup: {remaining_daemons}"
        fx.assert_invariants(allow_tui=True)

        reqs = [r for r in fx.server.requests if prompt in r.input_texts(role="user")]
        assert len(reqs) == 1, f"expected 1 request for {prompt!r}, got {len(reqs)}"
        req = reqs[0]
        dev_texts = req.input_texts(role="developer")
        th_mod.assert_markers_in_request(
            req, present=(extra_marker,) if wrapped else (), absent=() if wrapped else (extra_tag,),
        )
        perms_match = next((m for t in dev_texts if "<permissions instructions>" in t and (m := PERMS_RE.search(t))), None)

        obs = {
            "alive": alive,
            "banner_ok": banner in clean,
            "tui_ok": TUI_OK in clean,
            "originator": req.headers.get("originator"),
            "model": req.body.get("model"),
            "reasoning": req.body.get("reasoning"),
            "tools": [t.get("name") or t.get("type") for t in req.body.get("tools", [])],
            "perms": perms_match.groups() if perms_match else None,
            "user_prompts": [t for t in req.input_texts(role="user") if t == prompt],
            "base_calls": [len(th_mod.read_jsonl(p)) for p in base_logs],
            "extra_calls": len(th_mod.read_jsonl(extra_log)) if extra_log else 0,
            "seq": hook_seq(dev_texts, markers),
            "extra_in_dev": bool(extra_marker and extra_marker in "\n".join(dev_texts)),
            "extra_in_body": extra_tag in json.dumps(req.body),
        }
        if record_parents:
            parent_records = {label: th_mod.read_jsonl(parent_logs[label]) for _, _, _, _, label in BASE_HOOKS}
            obs["parent_modes"] = {
                label: [
                    "managed-daemon" if rec["managed_daemon"] else "non-daemon"
                    for rec in records
                ]
                for label, records in parent_records.items()
            }
            obs["parent_pids"] = {
                label: [rec["codex_pid"] for rec in records]
                for label, records in parent_records.items()
            }
            obs["daemon_pid"] = daemon_pid
            obs["daemon_socket_present"] = daemon_socket_present
        return obs


def compare_delivery_observations(native: dict, wrapped: dict) -> None:
    """Assert native baseline parity and scoped extra-hook delivery in wrapped mode."""
    assert native["base_calls"] == [1, 1, 1] and native["seq"] == EXPECTED_BASE_SEQ, (
        native["base_calls"], native["seq"]
    )
    assert wrapped["base_calls"] == native["base_calls"], (native["base_calls"], wrapped["base_calls"])
    assert [n for n in wrapped["seq"] if n != "extra_ss"] == EXPECTED_BASE_SEQ, wrapped["seq"]
    assert native["extra_calls"] == 0 and not native["extra_in_body"], native
    assert wrapped["extra_calls"] == 1 and wrapped["extra_in_dev"] and wrapped["seq"].count("extra_ss") == 1, wrapped
    assert native["alive"] and native["banner_ok"] and native["tui_ok"], native
    assert (
        len(native["user_prompts"]) == 1
        and native["tools"]
        and native["model"]
        and native["originator"]
        and native["perms"]
    ), native
    for key in ("alive", "banner_ok", "tui_ok", "originator", "model", "reasoning", "tools", "perms", "user_prompts"):
        assert wrapped[key] == native[key], f"{key}: native={native[key]!r} wrapped={wrapped[key]!r}"
