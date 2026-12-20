"""Cleanup checks for read-only Claude CLI bindings comparing fresh and repeat native writes."""

MEMBERS = [
    "cli.agents",
    "cli.agents.all",
    "cli.agents.cwd",
    "cli.auth.status",
    "cli.auto-mode.config",
    "cli.auto-mode.defaults",
]

import json
from pathlib import Path
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from filesystem_fixture import snapshot
from native_write_fixture import (
    LoopbackEndpoint,
    assert_no_owned_survivors,
    build_env,
    compare_fresh_and_repeat,
    install_deadline,
    make_layout,
    run_bounded,
    terminate_owned_proc,
)

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE_FILE = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None


def _compare_json_result(binding: str):
    def check(native_proc, harnctl_proc):
        doc = json.loads(harnctl_proc.stdout)
        assert doc["meta"] == {
            "harness": "claude",
            "namespace": "cli",
            "binding": binding,
            "implementation": "cli",
            "outcome": "observed",
        }, doc["meta"]
        assert doc["result"] == json.loads(native_proc.stdout), (binding, doc["result"], native_proc.stdout)

    return check


def _check_auth_status(native_proc, harnctl_proc):
    assert harnctl_proc.stderr == "", harnctl_proc.stderr
    doc = json.loads(harnctl_proc.stdout)
    assert doc["meta"] == {
        "harness": "claude",
        "namespace": "cli",
        "binding": "cli.auth.status",
        "implementation": "cli",
        "outcome": "observed",
    }, doc["meta"]
    result = doc["result"]
    native_json = json.loads(native_proc.stdout)
    assert set(result.keys()) == {
        "logged_in",
        "auth_method",
        "provider",
        "analytics_disabled",
        "login_expires_at",
        "console_profile_sign_in_offered",
        "redacted",
        "redacted_fields",
    }, result
    assert result["logged_in"] is False and native_json.get("loggedIn") is False, (result, native_json)
    assert result["auth_method"] == native_json.get("authMethod"), (result, native_json)
    assert result["provider"] == native_json.get("apiProvider"), (result, native_json)
    assert result["analytics_disabled"] == native_json.get("analyticsDisabled"), (result, native_json)
    assert result["redacted"] is True, result
    assert result["redacted_fields"] == ["configDirectory", "projectsDirectory"], result
    for key in ("projectsDirectory", "configDirectory"):
        if key in native_json:
            assert str(native_json[key]) not in harnctl_proc.stdout, (key, harnctl_proc.stdout)
    for forbidden in ("email", "orgId", "orgName"):
        assert forbidden not in harnctl_proc.stdout, (forbidden, harnctl_proc.stdout)


def main() -> None:
    install_deadline(120)
    with tempfile.TemporaryDirectory(prefix="harnctl-cu-reads-") as trace_tmp:
        trace_file = TRACE_FILE if TRACE_FILE is not None else Path(trace_tmp) / "trace.jsonl"
        if not trace_file.exists():
            trace_file.touch(mode=0o600)

        with LoopbackEndpoint() as srv:
            # 1. Fresh vs repeat native write & output parity across all read-only CLI commands.
            compare_fresh_and_repeat(
                binary=BINARY,
                trace_file=trace_file,
                port=srv.port,
                native_args=["auth", "status", "--json"],
                harnctl_args=["cli", "auth", "status"],
                env_override={"ANTHROPIC_AUTH_TOKEN": None},
                expected_native_rc=1,
                expected_harnctl_rc=0,
                compare_outputs=_check_auth_status,
            )
            compare_fresh_and_repeat(
                binary=BINARY,
                trace_file=trace_file,
                port=srv.port,
                native_args=["agents", "--json"],
                harnctl_args=["cli", "agents"],
                compare_outputs=_compare_json_result("cli.agents"),
            )
            compare_fresh_and_repeat(
                binary=BINARY,
                trace_file=trace_file,
                port=srv.port,
                native_args=["agents", "--json", "--all"],
                harnctl_args=["cli", "agents", "--all"],
                compare_outputs=_compare_json_result("cli.agents"),
            )
            compare_fresh_and_repeat(
                binary=BINARY,
                trace_file=trace_file,
                port=srv.port,
                native_args=["auto-mode", "config"],
                harnctl_args=["cli", "auto-mode", "config"],
                compare_outputs=_compare_json_result("cli.auto-mode.config"),
            )
            compare_fresh_and_repeat(
                binary=BINARY,
                trace_file=trace_file,
                port=srv.port,
                native_args=["auto-mode", "defaults"],
                harnctl_args=["cli", "auto-mode", "defaults"],
                compare_outputs=_compare_json_result("cli.auto-mode.defaults"),
            )
            compare_fresh_and_repeat(
                binary=BINARY,
                trace_file=trace_file,
                port=srv.port,
                native_args=["auto-mode", "defaults", "--label", "Test"],
                harnctl_args=["cli", "auto-mode", "defaults", "--label=Test"],
                compare_outputs=_compare_json_result("cli.auto-mode.defaults"),
            )

            # 2. Fresh-dir negative fail-closed checks must write zero files (even without .claude.json).
            with tempfile.TemporaryDirectory(prefix="harnctl-cu-reads-neg-") as neg_tmp:
                neg_root = Path(neg_tmp).resolve()
                home, config, project, tmpdir = make_layout(neg_root)
                env = build_env(home, config, tmpdir, srv.port)
                plain_file = neg_root / "plain.txt"
                plain_file.write_text("not-a-dir\n", encoding="utf-8")
                before_neg = snapshot(neg_root)
                for bad_cmd in (
                    ["cli", "auth", "status", "--json"],
                    ["cli", "auth", "status", "extra"],
                    ["cli", "agents", "--json"],
                    ["cli", "agents", "--cwd", str(neg_root / "missing")],
                    ["cli", "agents", "--cwd", str(plain_file)],
                    ["cli", "agents", "--all", "--all"],
                    ["cli", "agents", "--dangerously-skip-permissions"],
                    ["cli", "auto-mode", "config", "--json"],
                    ["cli", "auto-mode", "defaults", "--label"],
                    ["cli", "auto-mode", "defaults", "--label", ""],
                ):
                    res = run_bounded([str(BINARY), "claude", *bad_cmd], cwd=project, env=env)
                    assert res.returncode != 0 and not res.stdout, (bad_cmd, res.returncode, res.stdout, res.stderr)
                    assert snapshot(neg_root) == before_neg, f"fresh negative {bad_cmd} wrote residue"

            # 3. Populated disposable session fixture for cli.agents [--all] [--cwd DIR].
            with tempfile.TemporaryDirectory(prefix="harnctl-cu-agents-") as ag_tmp:
                root = Path(ag_tmp).resolve()
                home, config, project, tmpdir = make_layout(root)
                env = build_env(home, config, tmpdir, srv.port)
                proj_a = project / "proj-a"
                proj_a_sub = proj_a / "sub"
                proj_b = project / "proj-b"
                empty_dir = project / "empty-dir"
                proj_a_sub.mkdir(parents=True)
                proj_b.mkdir()
                empty_dir.mkdir()
                proj_a_link = project / "proj-a-link"
                proj_a_link.symlink_to(proj_a)
                sessions_dir = config / "sessions"
                sessions_dir.mkdir()

                proc_a = subprocess.Popen(
                    ["/bin/sleep", "30"],
                    cwd=proj_a_sub,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                )
                proc_b = subprocess.Popen(
                    ["/bin/sleep", "30"],
                    cwd=proj_b,
                    env=env,
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                )
                try:
                    sid_a = "11111111-2222-4333-8444-555555555551"
                    sid_b = "11111111-2222-4333-8444-555555555552"
                    (sessions_dir / f"{proc_a.pid}.json").write_text(
                        json.dumps(
                            {
                                "pid": proc_a.pid,
                                "sessionId": sid_a,
                                "cwd": str(proj_a_sub),
                                "startedAt": 1700000000001,
                                "kind": "interactive",
                                "entrypoint": "cli",
                                "name": "alpha",
                            }
                        ),
                        encoding="utf-8",
                    )
                    (sessions_dir / f"{proc_b.pid}.json").write_text(
                        json.dumps(
                            {
                                "pid": proc_b.pid,
                                "sessionId": sid_b,
                                "cwd": str(proj_b),
                                "startedAt": 1700000000002,
                                "kind": "interactive",
                                "entrypoint": "cli",
                                "name": "beta",
                            }
                        ),
                        encoding="utf-8",
                    )
                    # Seed .claude.json once via native agents so populated read checks expect zero delta.
                    seed = run_bounded(["claude", "agents", "--json"], cwd=project, env=env)
                    assert seed.returncode == 0, seed.stderr
                    before = snapshot(root)

                    for harn_opts, nat_opts in (
                        ([], []),
                        (["--all"], ["--all"]),
                        (["--cwd", str(proj_a)], ["--cwd", str(proj_a)]),
                        ([f"--cwd={proj_a_link}"], ["--cwd", str(proj_a.resolve())]),
                        (["--all", "--cwd", str(proj_a)], ["--all", "--cwd", str(proj_a)]),
                        (["--cwd", str(proj_b)], ["--cwd", str(proj_b)]),
                        (["--cwd", str(empty_dir)], ["--cwd", str(empty_dir)]),
                    ):
                        nat = run_bounded(["claude", "agents", "--json", *nat_opts], cwd=project, env=env)
                        assert nat.returncode == 0, nat.stderr
                        assert snapshot(root) == before, f"native agents mutated fixture: {nat_opts}"
                        hc = run_bounded(
                            [str(BINARY), "claude", f"--trace={trace_file}", "cli", "agents", *harn_opts],
                            cwd=project,
                            env=env,
                        )
                        assert hc.returncode == 0, hc.stderr
                        assert snapshot(root) == before, f"harnctl agents mutated fixture: {harn_opts}"
                        assert json.loads(hc.stdout)["result"] == json.loads(nat.stdout)
                finally:
                    terminate_owned_proc(proc_a)
                    terminate_owned_proc(proc_b)
                    assert_no_owned_survivors([proc_a.pid, proc_b.pid])

            assert not srv.blocked_reqs, f"unexpected network traffic: {srv.blocked_reqs}"
            assert not srv.messages_reqs, f"unexpected model requests: {srv.messages_reqs}"


if __name__ == "__main__":
    main()
