"""Cleanup check for cli/logs (background session log inspection) with fresh/repeat native write comparison."""

MEMBERS = ["logs"]

import json
from pathlib import Path
import sys
import tempfile
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from filesystem_fixture import snapshot
from native_write_fixture import (
    LoopbackEndpoint,
    assert_no_owned_survivors,
    build_env,
    install_deadline,
    make_layout,
    run_bounded,
)

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE_FILE = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None


def _wait_bg_agent(project: Path, env: dict[str, str], name: str, *, state: str | None = None) -> dict:
    deadline = time.monotonic() + 15.0
    while time.monotonic() < deadline:
        res = run_bounded(["claude", "agents", "--json", "--all"], cwd=project, env=env, timeout=10.0)
        assert res.returncode == 0, res.stderr
        rows = json.loads(res.stdout)
        matches = [r for r in rows if r.get("name") == name]
        if matches:
            row = matches[0]
            if state is None and row.get("pid") and row.get("sessionId"):
                return row
            if state is not None and row.get("state") == state:
                return row
        time.sleep(0.2)
    raise AssertionError(f"timed out waiting for background agent {name!r} (state={state!r})")


def main() -> None:
    install_deadline(120)
    with tempfile.TemporaryDirectory(prefix="harnctl-cu-logs-") as trace_tmp:
        trace_file = TRACE_FILE if TRACE_FILE is not None else Path(trace_tmp) / "trace.jsonl"
        if not trace_file.exists():
            trace_file.touch(mode=0o600)

        with LoopbackEndpoint(response_text="bg-logs-ok") as srv:
            # 1. Empty-dir missing-id check: native claude logs fails with zero writes;
            #    harnctl runs `claude agents --json --all` for Target::Session lookup (creating .claude.json + backup once)
            #    and writes nothing on repeat.
            for kind, cmd in (
                ("native", ["claude", "logs", "missing-id"]),
                ("harnctl", [str(BINARY), "claude", "cli", "logs", "missing-id"]),
            ):
                with tempfile.TemporaryDirectory(prefix=f"harnctl-cu-logs-empty-{kind}-") as empty_tmp:
                    eroot = Path(empty_tmp).resolve()
                    ehome, ecfg, eproj, etmp = make_layout(eroot)
                    eenv = build_env(ehome, ecfg, etmp, srv.port)
                    r1 = run_bounded(cmd, cwd=eproj, env=eenv, timeout=10.0)
                    assert r1.returncode != 0 and not r1.stdout, (kind, r1.returncode, r1.stdout)
                    snap1 = snapshot(eroot)
                    if kind == "native":
                        assert set(snap1.keys()) == {Path("home"), Path(".claude"), Path("project"), Path("tmp")}
                    r2 = run_bounded(cmd, cwd=eproj, env=eenv, timeout=10.0)
                    assert r2.returncode != 0 and not r2.stdout
                    assert snapshot(eroot) == snap1, f"{kind} repeat logs missing-id modified filesystem"

            # 2. Live and stopped background session logs via native claude --bg setup (no harnctl setup credit).
            with tempfile.TemporaryDirectory(prefix="harnctl-cu-logs-live-") as work_tmp:
                root = Path(work_tmp).resolve()
                home, config, project, tmpdir = make_layout(root)
                env = build_env(home, config, tmpdir, srv.port)
                rev_res = run_bounded([str(BINARY), "claude", "bindings"], cwd=project, env=env, timeout=10.0)
                assert rev_res.returncode == 0, rev_res.stderr
                revision = json.loads(rev_res.stdout)["result"]["installed_version"]

                (config / ".claude.json").write_text(
                    json.dumps(
                        {
                            "hasCompletedOnboarding": True,
                            "theme": "dark",
                            "lastOnboardingVersion": revision,
                            "projects": {str(project): {"hasTrustDialogAccepted": True}},
                        }
                    ),
                    encoding="utf-8",
                )
                # Pre-seed an empty local official-marketplace stub so background sessions
                # do not spawn background git-clone or tarball fetches during read-only checks.
                mkt_dir = config / "plugins" / "marketplaces" / "claude-plugins-official" / ".claude-plugin"
                mkt_dir.mkdir(parents=True)
                (mkt_dir / "marketplace.json").write_text(
                    json.dumps({"name": "claude-plugins-official", "owner": {"name": "Test"}, "plugins": []}),
                    encoding="utf-8",
                )
                (config / "plugins" / "known_marketplaces.json").write_text(
                    json.dumps(
                        {
                            "claude-plugins-official": {
                                "source": {"source": "github", "repo": "anthropics/claude-plugins-official"},
                                "installLocation": str(mkt_dir.parent),
                                "lastUpdated": "2026-12-20T00:00:00.000Z",
                            }
                        }
                    ),
                    encoding="utf-8",
                )

                owned_pids: list[int] = []
                try:
                    bg1 = run_bounded(
                        ["claude", "--bg", "--name", "orchid", "bg-logs-prompt"],
                        cwd=project,
                        env=env,
                        timeout=15.0,
                    )
                    assert bg1.returncode == 0, (bg1.stdout, bg1.stderr)
                    orchid = _wait_bg_agent(project, env, "orchid")
                    owned_pids.append(int(orchid["pid"]))

                    bg2 = run_bounded(
                        ["claude", "--bg", "--name", "cedar"],
                        cwd=project,
                        env=env,
                        timeout=15.0,
                    )
                    assert bg2.returncode == 0, (bg2.stdout, bg2.stderr)
                    cedar = _wait_bg_agent(project, env, "cedar")
                    owned_pids.append(int(cedar["pid"]))

                    orchid_id = orchid["id"]
                    cedar_id = cedar["id"]

                    # Wait until loopback reply has landed in orchid's timeline/logs.
                    log_deadline = time.monotonic() + 15.0
                    while time.monotonic() < log_deadline:
                        probe = run_bounded(["claude", "logs", orchid_id], cwd=project, env=env, timeout=10.0)
                        if probe.returncode == 0 and "bg-logs-ok" in probe.stdout:
                            break
                        time.sleep(0.2)
                    else:
                        raise AssertionError("background session did not emit bg-logs-ok in logs")

                    # Fresh & repeat caller environments for native vs harnctl logs.
                    outputs = {}
                    for kind, cmd in (
                        ("native", ["claude", "logs", orchid_id]),
                        ("harnctl", [str(BINARY), "claude", f"--trace={trace_file}", "cli", "logs", orchid_id]),
                    ):
                        chome = root / f"caller_{kind}_home"
                        ctmp = root / f"caller_{kind}_tmp"
                        chome.mkdir()
                        ctmp.mkdir()
                        cenv = dict(
                            env,
                            HOME=str(chome),
                            XDG_CONFIG_HOME=str(chome),
                            XDG_CACHE_HOME=str(chome),
                            TMPDIR=str(ctmp),
                        )
                        before = snapshot(root)
                        r1 = run_bounded(cmd, cwd=project, env=cenv, timeout=10.0)
                        assert r1.returncode == 0, (kind, r1.returncode, r1.stderr)
                        after1 = snapshot(root)
                        assert after1 == before, f"{kind} fresh cli logs modified filesystem"

                        r2 = run_bounded(cmd, cwd=project, env=cenv, timeout=10.0)
                        assert r2.returncode == 0, (kind, "repeat", r2.returncode, r2.stderr)
                        after2 = snapshot(root)
                        assert after2 == before, f"{kind} repeat cli logs modified filesystem"
                        outputs[kind] = r1.stdout

                    assert outputs["harnctl"] == outputs["native"] and "bg-logs-ok" in outputs["harnctl"]

                    # Sibling background session remains untouched and alive.
                    live_rows = json.loads(
                        run_bounded(["claude", "agents", "--json"], cwd=project, env=env, timeout=10.0).stdout
                    )
                    assert any(r.get("id") == cedar_id and r.get("pid") == cedar["pid"] for r in live_rows), live_rows

                    # Invalid / partial IDs and extra args fail closed without filesystem writes.
                    before_neg = snapshot(root)
                    for bad in (
                        ["cli", "logs", orchid_id[:4]],
                        ["cli", "logs", "missing-bg-id"],
                        ["cli", "logs", orchid_id, "extra"],
                        ["cli", "logs", f"interactive:{orchid['pid']}:{orchid['sessionId']}"],
                    ):
                        res = run_bounded([str(BINARY), "claude", *bad], cwd=project, env=env, timeout=10.0)
                        assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout, res.stderr)
                        assert snapshot(root) == before_neg, f"negative {bad} modified filesystem"

                    # Stop orchid via native claude stop and verify parity on stopped background session.
                    stop_res = run_bounded(["claude", "stop", orchid_id], cwd=project, env=env, timeout=10.0)
                    assert stop_res.returncode == 0, stop_res.stderr
                    _wait_bg_agent(project, env, "orchid", state="stopped")
                    before_stopped = snapshot(root)
                    nat_stopped = run_bounded(["claude", "logs", orchid_id], cwd=project, env=env, timeout=10.0)
                    hc_stopped = run_bounded(
                        [str(BINARY), "claude", f"--trace={trace_file}", "cli", "logs", orchid_id],
                        cwd=project,
                        env=env,
                        timeout=10.0,
                    )
                    assert hc_stopped.returncode == nat_stopped.returncode
                    assert hc_stopped.stdout == nat_stopped.stdout
                    assert snapshot(root) == before_stopped
                finally:
                    run_bounded(["claude", "daemon", "stop", "--any"], cwd=project, env=env, timeout=10.0)
                    if owned_pids:
                        assert_no_owned_survivors(owned_pids)


if __name__ == "__main__":
    main()
