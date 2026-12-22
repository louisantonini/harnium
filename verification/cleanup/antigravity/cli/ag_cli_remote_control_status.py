"""Check CLI remote-control status across empty and seeded homes without enabling remote access."""
MEMBERS = ["session.remote-control.status"]

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from verification.fixtures.filesystem_fixture import snapshot
from verification.fixtures.antigravity.loopback_fixture import (
    HoldableGeminiServer,
    descendants_of,
    init_dummy_auth,
    isolated_env,
    normalized_home_entries,
    seed_gemini_cli_home,
)

EXPECTED_META = {
    "harness": "antigravity",
    "namespace": "cli",
    "binding": "session.remote-control.status",
    "implementation": "cli",
    "outcome": "observed",
}


def run_cmd(
    cmd: list[str | Path],
    *,
    env: dict[str, str],
    cwd: Path,
    expected_rc: int = 0,
    timeout: int = 20,
) -> subprocess.CompletedProcess[str]:
    proc = subprocess.run(
        [str(c) for c in cmd],
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=timeout,
    )
    assert proc.returncode == expected_rc, (cmd, proc.returncode, proc.stdout, proc.stderr)
    return proc


def assert_status_parity(
    cli: list[str | Path],
    *,
    env_wrapped: dict[str, str],
    env_native: dict[str, str],
    cwd: Path,
) -> dict:
    nat = run_cmd(["agy", "remote-control", "status"], env=env_native, cwd=cwd)
    wrp = run_cmd(cli, env=env_wrapped, cwd=cwd)
    doc = json.loads(wrp.stdout)
    assert doc.get("meta") == EXPECTED_META, doc
    res = doc["result"]
    assert res["output"] == nat.stdout, (res["output"], nat.stdout)
    assert f"Daemon status: {res['daemon_status']}" in nat.stdout.splitlines(), res
    # Remote control is never enabled in this isolated test; inactive status must match native output.
    assert res["daemon_status"] == "not running", res
    return res


def main() -> None:
    binary = Path(sys.argv[1]).resolve(strict=True)
    trace_path = Path(sys.argv[2]).resolve()
    cli: list[str | Path] = [binary, "antigravity", f"--trace={trace_path}", "cli", "remote-control", "status"]

    with (
        tempfile.TemporaryDirectory(prefix="harnctl-cu-rc-status-") as work,
        HoldableGeminiServer() as srv,
    ):
        root = Path(work).resolve()
        home_empty = root / "home_empty"
        home_seed = root / "home_seed"
        home_wrapped = root / "home_wrapped"
        home_native = root / "home_native"
        tmp = root / "tmp"
        project = root / "project"
        for d in (home_empty, home_seed, tmp, project):
            d.mkdir()
        (project / "keep.txt").write_text("untouched\n", encoding="utf-8")
        before_project = snapshot(project)

        seed_gemini_cli_home(home_seed)
        init_dummy_auth(isolated_env(home_seed, tmp, base_url=srv.url), home_seed)
        shutil.copytree(home_seed, home_wrapped)
        shutil.copytree(home_seed, home_native)
        before_seed_entries = normalized_home_entries(home_wrapped)

        env_empty = isolated_env(home_empty, tmp, base_url=srv.url)
        env_wrapped = isolated_env(home_wrapped, tmp, base_url=srv.url)
        env_native = isolated_env(home_native, tmp, base_url=srv.url)

        # Reject unexpected arguments fail-closed before spawning native agy.
        before_empty = snapshot(home_empty)
        for bad_args in (["--json"], ["--start"]):
            bad = subprocess.run(
                [str(c) for c in [*cli, *bad_args]],
                cwd=project,
                env=env_empty,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=10,
            )
            assert bad.returncode != 0 and not bad.stdout, bad
        assert snapshot(home_empty) == before_empty

        # Empty isolated home parity and zero residue.
        assert_status_parity(cli, env_wrapped=env_empty, env_native=env_empty, cwd=project)
        assert snapshot(home_empty) == before_empty

        # Seeded isolated home parity and zero residue.
        assert_status_parity(cli, env_wrapped=env_wrapped, env_native=env_native, cwd=project)

        assert srv.requests == [], f"unexpected requests during remote-control status: {srv.requests}"
        leaked = [r for r in descendants_of(os.getpid()) if "agy" in r["command"] or "antigravity" in r["command"]]
        assert not leaked, leaked
        assert snapshot(project) == before_project
        assert not list(tmp.glob("harnctl-*"))

        wrapped_home = normalized_home_entries(home_wrapped)
        native_home = normalized_home_entries(home_native)
        assert wrapped_home == native_home == before_seed_entries, (
            f"home write mismatch: wrapped_vs_native={sorted(wrapped_home ^ native_home)} "
            f"wrapped_vs_seed={sorted(wrapped_home ^ before_seed_entries)}"
        )


if __name__ == "__main__":
    main()
