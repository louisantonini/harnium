"""Cleanup check for cli/stop using a scoped disposable foreground daemon."""

MEMBERS = ["stop"]

import json
from pathlib import Path
import sys
import tempfile

sys.dont_write_bytecode = True

from verification.fixtures.claude.bg_daemon_fixture import (
    DisposableBgDaemon,
    assert_no_trace_credit,
    expected_daemon_sock_dir,
    ps_identity,
    seed_isolated_config,
    snapshot_cc_daemon_siblings,
    verify_cc_daemon_siblings_untouched,
    wait_bg_agent,
    wait_logs_contain,
)
from verification.fixtures.filesystem_fixture import snapshot
from verification.fixtures.claude.native_write_fixture import (
    LoopbackEndpoint,
    assert_no_owned_survivors,
    build_env,
    install_deadline,
    make_layout,
    run_bounded,
)

BINARY = Path(sys.argv[1]).resolve(strict=True)
TRACE_FILE = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None


def main() -> None:
    install_deadline(120)
    with tempfile.TemporaryDirectory(prefix="harnctl-cu-stop-") as trace_tmp:
        trace_file = TRACE_FILE if TRACE_FILE is not None else Path(trace_tmp) / "trace.jsonl"
        if not trace_file.exists():
            trace_file.touch(mode=0o600)
        neg_trace = Path(trace_tmp) / "neg_trace.jsonl"
        neg_trace.touch(mode=0o600)

        with LoopbackEndpoint(response_text="bg-stop-seed-ok") as srv:
            # 1. Empty-store rejected invocations: no daemon spawned, no writes, no trace credit.
            with tempfile.TemporaryDirectory(prefix="harnctl-cu-stop-empty-") as empty_tmp:
                eroot = Path(empty_tmp).resolve()
                ehome, ecfg, eproj, etmp = make_layout(eroot)
                eenv = build_env(ehome, ecfg, etmp, srv.port)
                esock = expected_daemon_sock_dir(ecfg)
                esiblings = snapshot_cc_daemon_siblings(esock.name)
                before_empty = snapshot(eroot)
                for bad in (
                    ["cli", "stop", "missing-id"],
                    ["cli", "stop", ""],
                    ["cli", "stop", "-bad"],
                    ["cli", "stop", "missing-id", "extra"],
                ):
                    res = run_bounded([str(BINARY), "claude", f"--trace={neg_trace}", *bad], cwd=eproj, env=eenv, timeout=10.0)
                    assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout, res.stderr)
                    assert snapshot(eroot) == before_empty, f"rejected {bad} wrote files"
                    assert not esock.exists(), f"rejected {bad} created {esock}"
                verify_cc_daemon_siblings_untouched(esiblings, esock.name)
                assert_no_trace_credit(neg_trace)

            # 2. Live disposable foreground daemon, target + sibling background sessions.
            with tempfile.TemporaryDirectory(prefix="harnctl-cu-stop-live-") as work_tmp:
                root = Path(work_tmp).resolve()
                home, config, project, tmpdir = make_layout(root)
                env = build_env(home, config, tmpdir, srv.port)
                rev_res = run_bounded([str(BINARY), "claude", "bindings"], cwd=project, env=env, timeout=10.0)
                assert rev_res.returncode == 0, rev_res.stderr
                revision = json.loads(rev_res.stdout)["result"]["installed_version"]
                seed_isolated_config(config, project, revision)

                with DisposableBgDaemon(config, project, env) as daemon:
                    bg1 = run_bounded(
                        ["claude", "--bg", "--name", "orchid", "bg-stop-seed-prompt"],
                        cwd=project,
                        env=env,
                        timeout=15.0,
                    )
                    assert bg1.returncode == 0, (bg1.stdout, bg1.stderr)
                    orchid = wait_bg_agent(project, env, "orchid", daemon=daemon)

                    bg2 = run_bounded(
                        ["claude", "--bg", "--name", "cedar"],
                        cwd=project,
                        env=env,
                        timeout=15.0,
                    )
                    assert bg2.returncode == 0, (bg2.stdout, bg2.stderr)
                    cedar = wait_bg_agent(project, env, "cedar", daemon=daemon)

                    orchid_id = orchid["id"]
                    cedar_id = cedar["id"]
                    orchid_pid = int(orchid["pid"])
                    cedar_pid = int(cedar["pid"])
                    orchid_ident = ps_identity(orchid_pid)
                    cedar_ident = ps_identity(cedar_pid)
                    assert orchid_ident is not None and cedar_ident is not None

                    wait_logs_contain(project, env, orchid_id, "bg-stop-seed-ok")

                    # 2a. Rejected stop invocations on live daemon (no trace credit, target & sibling intact).
                    proj_before = snapshot(project)
                    for bad in (
                        ["cli", "stop", orchid_id[:4]],
                        ["cli", "stop", "orchid"],
                        ["cli", "stop", "missing-bg-id"],
                        ["cli", "stop", orchid_id, "extra"],
                        ["cli", "stop", f"interactive:{orchid_pid}:{orchid['sessionId']}"],
                    ):
                        res = run_bounded(
                            [str(BINARY), "claude", f"--trace={neg_trace}", *bad],
                            cwd=project,
                            env=env,
                            timeout=10.0,
                        )
                        assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout, res.stderr)
                    assert snapshot(project) == proj_before
                    assert_no_trace_credit(neg_trace)
                    assert ps_identity(orchid_pid) == orchid_ident
                    assert ps_identity(cedar_pid) == cedar_ident

                    # 2b. Stop only orchid via harnctl cli stop.
                    stop_res = run_bounded(
                        [str(BINARY), "claude", f"--trace={trace_file}", "cli", "stop", orchid_id],
                        cwd=project,
                        env=env,
                        timeout=15.0,
                    )
                    assert stop_res.returncode == 0, (stop_res.returncode, stop_res.stdout, stop_res.stderr)
                    assert stop_res.stdout == f"stopped {orchid_id}\n", repr(stop_res.stdout)
                    assert stop_res.stderr == "", repr(stop_res.stderr)
                    assert_no_owned_survivors([orchid_pid])

                    stopped_orchid = wait_bg_agent(project, env, "orchid", state="stopped", daemon=daemon)
                    assert stopped_orchid.get("state") == "stopped" and stopped_orchid.get("pid") is None, (
                        stopped_orchid
                    )
                    active_rows = json.loads(
                        run_bounded(["claude", "agents", "--json"], cwd=project, env=env, timeout=10.0).stdout
                    )
                    assert not any(r.get("id") == orchid_id for r in active_rows), active_rows
                    assert any(r.get("id") == cedar_id and r.get("pid") == cedar_pid for r in active_rows), active_rows
                    assert ps_identity(cedar_pid) == cedar_ident
                    assert snapshot(project) == proj_before

                    # Conversation transcript remains preserved after stop (native contract), while live logs fail closed.
                    transcripts = list((config / "projects").rglob(f"{orchid['sessionId']}.jsonl"))
                    assert len(transcripts) == 1, transcripts
                    assert "bg-stop-seed-ok" in transcripts[0].read_text(encoding="utf-8")
                    stopped_logs = run_bounded(["claude", "logs", orchid_id], cwd=project, env=env, timeout=10.0)
                    assert stopped_logs.returncode != 0 and not stopped_logs.stdout, (
                        stopped_logs.returncode,
                        stopped_logs.stdout,
                        stopped_logs.stderr,
                    )

                    # 2c. Re-stopping an already-stopped session fails closed without trace credit or harm to cedar.
                    re_stop = run_bounded(
                        [str(BINARY), "claude", f"--trace={neg_trace}", "cli", "stop", orchid_id],
                        cwd=project,
                        env=env,
                        timeout=10.0,
                    )
                    assert re_stop.returncode != 0 and not re_stop.stdout, (
                        re_stop.returncode,
                        re_stop.stdout,
                        re_stop.stderr,
                    )
                    assert (
                        "unsupported instance state" in re_stop.stderr
                        or "no listed session with that exact id" in re_stop.stderr
                    ), re_stop.stderr
                    assert_no_trace_credit(neg_trace)
                    assert ps_identity(cedar_pid) == cedar_ident

                    # 2d. Fresh background session launch still succeeds after stop; native stop parity on cedar.
                    bg3 = run_bounded(
                        ["claude", "--bg", "--name", "willow"],
                        cwd=project,
                        env=env,
                        timeout=15.0,
                    )
                    assert bg3.returncode == 0, (bg3.stdout, bg3.stderr)
                    willow = wait_bg_agent(project, env, "willow", daemon=daemon)
                    assert ps_identity(int(willow["pid"])) is not None

                    nat_stop = run_bounded(["claude", "stop", cedar_id], cwd=project, env=env, timeout=15.0)
                    assert nat_stop.returncode == 0, nat_stop.stderr
                    assert nat_stop.stdout == f"stopped {cedar_id}\n", repr(nat_stop.stdout)
                    assert_no_owned_survivors([cedar_pid])
                    wait_bg_agent(project, env, "cedar", state="stopped", daemon=daemon)
                    assert ps_identity(int(willow["pid"])) is not None
                    assert snapshot(project) == proj_before

        # 3. Verify positive trace receipt.
        receipts = [json.loads(line) for line in trace_file.read_text(encoding="utf-8").splitlines() if line.strip()]
        assert any(
            r.get("harness") == "claude"
            and r.get("namespace") == "cli"
            and r.get("binding") == "stop"
            and r.get("implementation") == "cli"
            and r.get("outcome") == "handoff_requested"
            for r in receipts
        ), receipts
        assert_no_trace_credit(neg_trace)


if __name__ == "__main__":
    main()
