"""Check CLI agent list, plugin list, and plugin validate with direct native comparison."""
MEMBERS = ["extensions.agent.list", "extensions.plugin.list", "extensions.plugin.validate"]

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from verification.fixtures.filesystem_fixture import snapshot
from verification.fixtures.antigravity.loopback_fixture import descendants_of, isolated_env, normalized_home_entries


def run_cmd(cmd: list[str | Path], *, env: dict[str, str], cwd: Path, expected_rc: int = 0) -> subprocess.CompletedProcess:
    proc = subprocess.run(
        [str(c) for c in cmd],
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=20,
    )
    assert proc.returncode == expected_rc, (cmd, proc.returncode, proc.stdout, proc.stderr)
    return proc


def main() -> None:
    binary = Path(sys.argv[1]).resolve(strict=True)
    trace_path = Path(sys.argv[2]).resolve()
    cli = [binary, "antigravity", f"--trace={trace_path}", "cli"]

    with tempfile.TemporaryDirectory(prefix="harnctl-cu-cli-ext-") as work:
        root = Path(work).resolve()
        home_wrapped = root / "home_wrapped"
        home_native = root / "home_native"
        tmp = root / "tmp"
        project = root / "project"
        plugin_bad = root / "plugin_bad"
        plugin_good = root / "plugin_good"
        for d in (home_wrapped, home_native, tmp, project, plugin_bad, plugin_good):
            d.mkdir()
        (project / "keep.txt").write_text("untouched\n", encoding="utf-8")
        (plugin_good / "plugin.json").write_text(
            json.dumps({"name": "probe", "version": "0.1.0", "description": "Local probe"}),
            encoding="utf-8",
        )
        for h in (home_wrapped, home_native):
            agent = h / ".gemini" / "agents" / "probe.md"
            agent.parent.mkdir(parents=True)
            agent.write_text("---\nname: local-probe\ndescription: Check local listing\n---\nRead only.\n", encoding="utf-8")

        env_wrapped = isolated_env(home_wrapped, tmp)
        env_native = isolated_env(home_native, tmp)
        before_project = snapshot(project)
        before_bad = snapshot(plugin_bad)
        before_good = snapshot(plugin_good)

        # Reject invalid validate target before spawning native agy.
        bad_arg = subprocess.run(
            [*cli, "plugin", "validate", "-bad"],
            cwd=project,
            env=env_wrapped,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=10,
        )
        assert bad_arg.returncode != 0 and not bad_arg.stdout, bad_arg

        # Direct native vs wrapped parity across agent list, plugin list, and plugin validate.
        nat_agent = run_cmd(["agy", "agents"], env=env_native, cwd=project)
        wrp_agent = run_cmd([*cli, "agent", "list"], env=env_wrapped, cwd=project)
        assert wrp_agent.stdout == nat_agent.stdout and wrp_agent.stdout.splitlines() == ["local-probe"], (
            wrp_agent.stdout,
            nat_agent.stdout,
        )

        nat_plist = run_cmd(["agy", "plugin", "list", "--json"], env=env_native, cwd=project)
        wrp_plist = run_cmd([*cli, "plugin", "list"], env=env_wrapped, cwd=project)
        assert json.loads(wrp_plist.stdout) == json.loads(nat_plist.stdout) == [], (wrp_plist.stdout, nat_plist.stdout)

        nat_val_bad = run_cmd(["agy", "plugin", "validate", plugin_bad, "--json"], env=env_native, cwd=project, expected_rc=1)
        wrp_val_bad = run_cmd([*cli, "plugin", "validate", plugin_bad], env=env_wrapped, cwd=project, expected_rc=1)
        assert json.loads(wrp_val_bad.stdout) == json.loads(nat_val_bad.stdout)
        assert any(f["severity"] == "error" for f in json.loads(wrp_val_bad.stdout)["findings"])

        nat_val_good = run_cmd(["agy", "plugin", "validate", plugin_good, "--strict", "--json"], env=env_native, cwd=project)
        wrp_val_good = run_cmd([*cli, "plugin", "validate", plugin_good, "--strict"], env=env_wrapped, cwd=project)
        assert json.loads(wrp_val_good.stdout) == json.loads(nat_val_good.stdout)
        parsed_good = json.loads(wrp_val_good.stdout)
        assert parsed_good["name"] == "probe" and Path(parsed_good["dir"]).resolve() == plugin_good

        leaked = [r for r in descendants_of(os.getpid()) if "agy" in r["command"] or "antigravity" in r["command"]]
        assert not leaked, leaked
        assert snapshot(project) == before_project
        assert snapshot(plugin_bad) == before_bad
        assert snapshot(plugin_good) == before_good
        assert not list(tmp.glob("harnctl-*"))

        wrapped_home = normalized_home_entries(home_wrapped)
        native_home = normalized_home_entries(home_native)
        assert wrapped_home == native_home, (
            f"home write mismatch: extra={sorted(wrapped_home - native_home)} missing={sorted(native_home - wrapped_home)}"
        )


if __name__ == "__main__":
    main()
