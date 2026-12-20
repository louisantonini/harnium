"""Ordinary unit tests for Codex version-probe mismatch enforcement and residue cleanup across both TMPDIR layouts."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import select
import socket
import subprocess
import sys
import tempfile
import threading
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "cleanup"))
sys.path.insert(0, str(ROOT / "cleanup" / "codex"))

from filesystem_fixture import snapshot  # noqa: E402
from version_probe_fixture import (  # noqa: E402
    LAYOUTS,
    _diff_paths,
    _normalize_snapshot,
    invoke_checked,
    setup_layout,
)

BINARY = Path(os.environ.get("HARNCTL_BIN", ROOT / "target/debug/harnctl")).resolve(strict=True)
REVISION = json.loads((ROOT / "inventory/codex/target.json").read_text(encoding="utf-8"))["revision"]


def write_mismatch_codex(bin_dir: Path, log_file: Path, version_output: str) -> Path:
    """Create a stand-in codex executable that simulates arg0 temp extraction and stderr warnings on --version."""
    bin_dir.mkdir(parents=True, exist_ok=True)
    script = bin_dir / "codex"
    script.write_text(
        f"""#!{sys.executable}
import json, os, sys
from pathlib import Path

log_file = Path({str(log_file)!r})
args = sys.argv[1:]
entry = {{
    "args": args,
    "cwd": os.path.realpath(os.getcwd()),
    "codex_home": os.environ.get("CODEX_HOME"),
    "home": os.environ.get("HOME"),
    "tmpdir": os.environ.get("TMPDIR"),
    "xdg_config": os.environ.get("XDG_CONFIG_HOME"),
    "xdg_cache": os.environ.get("XDG_CACHE_HOME"),
    "xdg_data": os.environ.get("XDG_DATA_HOME"),
    "xdg_state": os.environ.get("XDG_STATE_HOME"),
}}
with log_file.open("a", encoding="utf-8") as fh:
    fh.write(json.dumps(entry) + "\\n")

if args == ["--version"]:
    codex_home = os.environ.get("CODEX_HOME")
    if codex_home:
        arg0_dir = Path(codex_home) / "tmp" / "arg0-macos" / "codex-arg0-sim"
        arg0_dir.mkdir(parents=True, exist_ok=True)
        (arg0_dir / ".lock").write_text("", encoding="utf-8")
        (arg0_dir / "apply_patch").write_text("sim", encoding="utf-8")
    sys.stderr.write("WARNING: proceeding, even though we could not create PATH aliases\\n")
    sys.stdout.write({version_output!r})
    sys.exit(0)

sys.exit(99)
""",
        encoding="utf-8",
    )
    script.chmod(0o700)
    return script


@contextmanager
def listening_unix_socket(socket_path: Path):
    """Bind a bounded AF_UNIX listener and verify zero connections occur during mismatch rejection."""
    socket_path.parent.mkdir(parents=True, exist_ok=True)
    srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    srv.bind(str(socket_path))
    socket_path.chmod(0o600)
    srv.listen(4)
    stop = threading.Event()
    state = {"accepted": 0}

    def serve():
        while not stop.is_set():
            readable, _, _ = select.select([srv], [], [], 0.05)
            if readable:
                try:
                    conn, _ = srv.accept()
                except OSError:
                    break
                state["accepted"] += 1
                conn.close()

    thread = threading.Thread(target=serve, daemon=True)
    thread.start()
    try:
        yield state
    finally:
        stop.set()
        thread.join(timeout=5)
        srv.close()


def run_mismatch_checked(
    args: list[str],
    *,
    env: dict,
    cwd: Path,
    watch_root: Path,
    before: dict,
    layout: str,
    expected_version: str,
    trace: Path | None = None,
) -> subprocess.CompletedProcess:
    """Execute harnctl under mismatch conditions and assert zero filesystem residue in watch_root."""
    cmd = [str(BINARY), "codex"]
    if trace is not None:
        cmd.append(f"--trace={trace}")
    cmd.extend(args)

    watch_root_resolved = watch_root.resolve()
    tmpdir = Path(env["TMPDIR"]).resolve()
    tmp_before_stat = tmpdir.lstat()

    res = subprocess.run(
        cmd,
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=15,
    )

    tmp_after_stat = tmpdir.lstat()
    assert (tmp_after_stat.st_ino, tmp_after_stat.st_mode) == (tmp_before_stat.st_ino, tmp_before_stat.st_mode), (
        f"{layout}: TMPDIR inode/mode modified by {args}"
    )
    expected = _normalize_snapshot(before, watch_root_resolved, tmpdir)
    after = _normalize_snapshot(snapshot(watch_root), watch_root_resolved, tmpdir)
    if after != expected:
        diff = ", ".join(_diff_paths(expected, after))
        raise AssertionError(f"{layout}: fixture modified by {args}: {diff}")

    assert res.returncode != 0, (layout, args, res.returncode, res.stderr)
    assert res.stdout == "", (layout, args, res.stdout)
    assert f"unsupported Codex revision {expected_version} (expected {REVISION})" in res.stderr, (
        layout, args, res.stderr
    )
    assert "WARNING:" not in res.stderr, (layout, args, res.stderr)
    return res


def assert_probe_isolated(
    entries: list[dict],
    *,
    expected_count: int,
    orig_codex_home: Path,
    orig_home: Path,
    orig_tmpdir: Path,
    orig_project: Path,
    orig_xdg_prefix: Path,
):
    """Assert every codex invocation was an isolated --version probe whose scope was removed."""
    assert len(entries) == expected_count, f"expected {expected_count} probes, got {len(entries)}: {entries}"
    for entry in entries:
        assert entry["args"] == ["--version"], f"unexpected non-version invocation: {entry}"
        probe_codex_home = Path(entry["codex_home"])
        probe_home = Path(entry["home"])
        probe_tmpdir = Path(entry["tmpdir"])
        probe_cwd = Path(entry["cwd"])

        assert probe_codex_home != orig_codex_home
        assert probe_home != orig_home
        assert probe_tmpdir != orig_tmpdir
        assert probe_cwd != orig_project
        assert probe_tmpdir.is_relative_to(orig_tmpdir)
        assert probe_codex_home.is_relative_to(probe_tmpdir)
        assert probe_home.is_relative_to(probe_tmpdir)
        assert probe_cwd.is_relative_to(probe_tmpdir)
        for key in ("xdg_config", "xdg_cache", "xdg_data", "xdg_state"):
            xdg_val = Path(entry[key])
            assert xdg_val == probe_home, (key, xdg_val, probe_home)
            assert not xdg_val.is_relative_to(orig_xdg_prefix), (key, xdg_val)
        assert not probe_tmpdir.exists(), f"probe scope residue left behind: {probe_tmpdir}"


class CodexVersionProbeMismatchTests(unittest.TestCase):

    def test_mismatch_enforcement_and_zero_residue_in_both_tmpdir_layouts(self):
        tid = "019d0000-0000-7000-8000-000000000001"
        # Short /tmp root keeps AF_UNIX socket paths below macOS sun_path limit (104 bytes).
        with tempfile.TemporaryDirectory(dir="/tmp", prefix="hc-v") as work:
            root = Path(work).resolve()
            bin_dir = root / "bin"
            log_file = root / "calls.jsonl"
            write_mismatch_codex(bin_dir, log_file, "codex-cli 0.178.0\n")

            for layout in LAYOUTS:
                with self.subTest(layout=layout):
                    log_file.write_text("", encoding="utf-8")
                    base, codex_home, tmpdir, project, base_env = setup_layout(root, layout)
                    env = {**base_env, "PATH": f"{bin_dir}{os.pathsep}{base_env['PATH']}"}

                    keep_dir = codex_home / "tmp" / "arg0-macos" / "existing"
                    keep_dir.mkdir(parents=True, exist_ok=True)
                    keep_file = keep_dir.joinpath("keep.txt")
                    keep_file.write_text("preserve-me\n", encoding="utf-8")

                    sessions = codex_home / "sessions" / "2026" / "01" / "01"
                    sessions.mkdir(parents=True, exist_ok=True)
                    rollout_file = sessions / f"rollout-2026-01-01T00-00-00-{tid}.jsonl"
                    rollout_file.write_text(
                        json.dumps({
                            "timestamp": "2026-01-01T00:00:00.000Z",
                            "type": "session_meta",
                            "payload": {"id": tid},
                        }) + "\n",
                        encoding="utf-8",
                    )

                    explicit_sock = root / f"{layout}.sock"
                    home_sock = codex_home / "app-server-control" / "app-server-control.sock"
                    trace_file = root / f"trace-{layout}.jsonl"
                    trace_file.touch(mode=0o600)

                    with (
                        listening_unix_socket(explicit_sock) as explicit_srv,
                        listening_unix_socket(home_sock) as home_srv,
                    ):
                        before = snapshot(base)

                        # 1. Discovery bindings reports mismatch and marks ExactCli interfaces unavailable.
                        caps = invoke_checked(
                            BINARY, None, ["bindings"],
                            env=env, cwd=project, watch_root=base, before=before, layout=layout,
                        )
                        result = caps["result"]
                        self.assertEqual(result["installed_version"], "0.178.0")
                        self.assertIs(result["version_match"], False)
                        self.assertIs(result["interfaces"]["discovery"]["bindings"]["available"], True)
                        self.assertIs(result["interfaces"]["cli"]["launch.exec"]["available"], True)
                        for iface in ("rollout", "process", "app-server"):
                            for op, meta in result["interfaces"][iface].items():
                                self.assertIs(meta["available"], False, (layout, iface, op))

                        # 2. Rollout read fails closed without emitting a trace receipt and with zero residue.
                        run_mismatch_checked(
                            ["rollout", "session", "identity", "--file", str(rollout_file)],
                            env=env, cwd=project, watch_root=base, before=before,
                            layout=layout, expected_version="0.178.0", trace=trace_file,
                        )
                        self.assertEqual(trace_file.read_text(encoding="utf-8"), "")

                        # 3. Process reads fail closed with zero residue.
                        for proc_args in (
                            ["process", "instance", "list", "--project", str(project)],
                            ["process", "thread", "writer", "--codex-home", str(codex_home), "--thread", tid],
                        ):
                            run_mismatch_checked(
                                proc_args,
                                env=env, cwd=project, watch_root=base, before=before,
                                layout=layout, expected_version="0.178.0",
                            )

                        # 4. Stdio app-server fails closed before launching app-server subprocess.
                        run_mismatch_checked(
                            ["app-server", "model", "list", "--project", str(project)],
                            env=env, cwd=project, watch_root=base, before=before,
                            layout=layout, expected_version="0.178.0",
                        )

                        # 5. Live Unix sockets (--socket and --codex-home) are never connected to on mismatch.
                        run_mismatch_checked(
                            ["app-server", "turn", "status", "--socket", str(explicit_sock), "--thread", tid],
                            env=env, cwd=project, watch_root=base, before=before,
                            layout=layout, expected_version="0.178.0", trace=trace_file,
                        )
                        self.assertEqual(trace_file.read_text(encoding="utf-8"), "")
                        run_mismatch_checked(
                            ["app-server", "session", "loaded", "--codex-home", str(codex_home)],
                            env=env, cwd=project, watch_root=base, before=before,
                            layout=layout, expected_version="0.178.0",
                        )

                        # 6. Repeated mismatch probes leave zero residue and keep pre-existing files intact.
                        run_mismatch_checked(
                            ["rollout", "session", "identity", "--file", str(rollout_file)],
                            env=env, cwd=project, watch_root=base, before=before,
                            layout=layout, expected_version="0.178.0",
                        )
                        run_mismatch_checked(
                            ["app-server", "model", "list", "--project", str(project)],
                            env=env, cwd=project, watch_root=base, before=before,
                            layout=layout, expected_version="0.178.0",
                        )

                        self.assertEqual(explicit_srv["accepted"], 0)
                        self.assertEqual(home_srv["accepted"], 0)
                        self.assertEqual(keep_file.read_text(encoding="utf-8"), "preserve-me\n")
                        self.assertFalse((codex_home / "tmp" / "arg0-macos" / "codex-arg0-sim").exists())

                    entries = [json.loads(line) for line in log_file.read_text(encoding="utf-8").splitlines()]
                    assert_probe_isolated(
                        entries,
                        expected_count=9,
                        orig_codex_home=codex_home,
                        orig_home=base_env["HOME"] if isinstance(base_env["HOME"], Path) else Path(base_env["HOME"]).resolve(),
                        orig_tmpdir=tmpdir,
                        orig_project=project.resolve(),
                        orig_xdg_prefix=(base / "xdg").resolve(),
                    )

    def test_newer_unsupported_version_enforced_without_residue_in_both_layouts(self):
        with tempfile.TemporaryDirectory(dir="/tmp", prefix="hc-v") as work:
            root = Path(work).resolve()
            bin_dir = root / "bin"
            log_file = root / "calls.jsonl"
            write_mismatch_codex(bin_dir, log_file, "codex 0.180.0\n")

            for layout in LAYOUTS:
                with self.subTest(layout=layout):
                    log_file.write_text("", encoding="utf-8")
                    base, codex_home, tmpdir, project, base_env = setup_layout(root, layout)
                    env = {**base_env, "PATH": f"{bin_dir}{os.pathsep}{base_env['PATH']}"}

                    keep_dir = codex_home / "tmp" / "arg0-macos" / "existing"
                    keep_dir.mkdir(parents=True, exist_ok=True)
                    keep_file = keep_dir / "keep.txt"
                    keep_file.write_text("preserve-me\n", encoding="utf-8")

                    before = snapshot(base)
                    for args in (
                        ["app-server", "model", "list", "--project", str(project)],
                        ["process", "instance", "list", "--project", str(project)],
                    ):
                        run_mismatch_checked(
                            args,
                            env=env, cwd=project, watch_root=base, before=before,
                            layout=layout, expected_version="0.180.0",
                        )

                    self.assertEqual(keep_file.read_text(encoding="utf-8"), "preserve-me\n")
                    entries = [json.loads(line) for line in log_file.read_text(encoding="utf-8").splitlines()]
                    assert_probe_isolated(
                        entries,
                        expected_count=2,
                        orig_codex_home=codex_home,
                        orig_home=Path(base_env["HOME"]).resolve(),
                        orig_tmpdir=tmpdir,
                        orig_project=project.resolve(),
                        orig_xdg_prefix=(base / "xdg").resolve(),
                    )


if __name__ == "__main__":
    unittest.main()
