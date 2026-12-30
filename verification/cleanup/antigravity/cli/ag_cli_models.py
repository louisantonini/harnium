"""Check CLI model list with isolated home and direct native comparison."""
MEMBERS = ["models.list"]

from pathlib import Path
import subprocess
import sys
import tempfile

from verification.fixtures.filesystem_fixture import snapshot
from verification.fixtures.antigravity.loopback_fixture import (
    HoldableGeminiServer,
    isolated_env,
    normalized_home_entries,
    seed_gemini_cli_home,
)


def main() -> None:
    binary = Path(sys.argv[1]).resolve(strict=True)
    trace_path = Path(sys.argv[2]).resolve()
    cli = [binary, "antigravity", f"--trace={trace_path}", "cli", "model", "list"]

    with tempfile.TemporaryDirectory(prefix="harnctl-cu-models-") as work, HoldableGeminiServer() as srv:
        root = Path(work).resolve()
        home_wrapped = root / "home_wrapped"
        home_native = root / "home_native"
        tmp = root / "tmp"
        project = root / "project"
        for d in (home_wrapped, home_native, tmp, project):
            d.mkdir()
        (project / "keep.txt").write_text("untouched\n", encoding="utf-8")
        seed_gemini_cli_home(home_wrapped)
        seed_gemini_cli_home(home_native)

        env_wrapped = isolated_env(home_wrapped, tmp, base_url=srv.url)
        env_native = isolated_env(home_native, tmp, base_url=srv.url)
        before_project = snapshot(project)

        # Unexpected arguments must fail without reaching native agy.
        bad = subprocess.run(
            [*cli, "--json"],
            cwd=project,
            env=env_wrapped,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=10,
        )
        assert bad.returncode != 0 and not bad.stdout, bad

        nat = subprocess.run(
            ["agy", "models"],
            cwd=project,
            env=env_native,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=20,
            check=True,
        )
        wrp = subprocess.run(
            cli,
            cwd=project,
            env=env_wrapped,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=20,
            check=True,
        )
        assert wrp.stdout == nat.stdout and len(wrp.stdout.splitlines()) >= 1, (wrp.stdout, nat.stdout)
        assert srv.requests == [], f"unexpected model requests during model list: {srv.requests}"
        assert snapshot(project) == before_project
        assert not list(tmp.glob("harnctl-*"))

        wrapped_home = normalized_home_entries(home_wrapped)
        native_home = normalized_home_entries(home_native)
        assert wrapped_home == native_home, (
            f"home write mismatch: extra={sorted(wrapped_home - native_home)} missing={sorted(native_home - wrapped_home)}"
        )


if __name__ == "__main__":
    main()
