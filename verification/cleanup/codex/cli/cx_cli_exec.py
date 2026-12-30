"""Cleanup check for Codex CLI exec, instructions, and exec resume: positive outcomes, no residue, no collateral peer mutation, clean recovery after abrupt termination."""

MEMBERS = [
    "launch.exec",
    "launch.exec.cd",
    "launch.exec.model",
    "launch.exec.sandbox",
    "launch.exec.instructions",
    "launch.exec.instructions-file",
    "launch.exec.output_schema",
    "launch.exec.ephemeral",
    "launch.exec.skip_git_repo_check",
    "launch.exec.strict_config",
    "exec.control.resume",
]

import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import threading
import xml.etree.ElementTree as ET

sys.dont_write_bytecode = True
import verification.fixtures.codex.codex_fixture as fx_mod


binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None


def run_cli(args, *, env, cwd, timeout=30):
    return subprocess.run(
        [binary, *args],
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        timeout=timeout,
        capture_output=True,
        text=True,
    )


def rollout_files(codex_home: Path) -> dict[Path, bytes]:
    files = {}
    for sub in ("sessions", "archived_sessions"):
        d = codex_home / sub
        if d.exists():
            for p in d.rglob("*"):
                if p.is_file():
                    files[p.relative_to(codex_home)] = p.read_bytes()
    return files


def assert_exec_context(requests, *, model, cwd, writable):
    req, = requests
    assert req.body["model"] == model, req.body["model"]
    context, = [
        ET.fromstring(text) for text in req.input_texts(role="user")
        if text.startswith("<environment_context>")
    ]
    assert context.findtext("cwd") == str(cwd), context.findtext("cwd")
    policy = context.find("filesystem/permission_profile/file_system")
    assert policy is not None and policy.get("type") == "restricted"
    writes = policy.findall("entry[@access='write']")
    if writable:
        assert any(entry.findtext("path") == str(cwd) for entry in writes), ET.tostring(policy)
    else:
        assert not writes, ET.tostring(policy)


kill_arrived = threading.Event()
kill_release = threading.Event()


def responder(req):
    if "abrupt-kill-probe" in req.input_texts(role="user"):
        kill_arrived.set()
        kill_release.wait(timeout=15.0)
    if "loopback-cleanup-fail-probe" in req.input_texts(role="user"):
        return [
            fx_mod.ev_response_created("resp_cleanup_fail"),
            {
                "type": "response.failed",
                "response": {
                    "id": "resp_cleanup_fail",
                    "status": "failed",
                    "error": {"code": "server_error", "message": "cleanup fail probe"},
                },
            },
        ]
    return fx_mod.text_response("cx-cli-exec-ok")


with fx_mod.CodexFixture(responder=responder, default_text="cx-cli-exec-ok") as fx:
    trace_file = trace_arg if trace_arg is not None else fx.root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    config_before = (fx.codex_home / "config.toml").read_bytes()
    proj_before = set(fx.project.rglob("*"))

    # 1. Verify turn-local overrides in the actual Responses request.
    alternate = fx.root / "alternate"
    alternate.mkdir()
    res_eph = run_cli(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "--sandbox",
            "workspace-write",
            "--model",
            "gpt-local-exec",
            "--cd",
            str(alternate),
            "ephemeral-probe",
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert res_eph.returncode == 0, res_eph.stderr
    eph_doc = json.loads(res_eph.stdout)
    assert eph_doc["meta"] == {
        "harness": "codex",
        "namespace": "cli",
        "binding": "launch.exec",

        "outcome": "dispatched",
    }, eph_doc["meta"]
    assert eph_doc["result"]["status"] == "completed", eph_doc["result"]
    assert eph_doc["result"]["text"] == "cx-cli-exec-ok", eph_doc["result"]
    assert_exec_context(fx.server.requests, model="gpt-local-exec", cwd=alternate, writable=True)
    assert not list(alternate.iterdir())
    assert rollout_files(fx.codex_home) == {}, f"ephemeral exec left rollouts: {rollout_files(fx.codex_home).keys()}"
    assert set(fx.project.rglob("*")) == proj_before
    assert (fx.codex_home / "config.toml").read_bytes() == config_before

    # 2. Instructions and instructions-file take positive effect, leave no residue, and do not leak.
    instr_file = fx.root / "custom_instr.txt"
    instr_file.write_text("UNIQUE_CLEANUP_FILE_INSTR_MARKER")

    req_before_instr = len(fx.server.requests)
    res_instr = run_cli(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "--instructions",
            "UNIQUE_CLEANUP_INLINE_INSTR_MARKER",
            "instr-probe-1",
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert res_instr.returncode == 0, res_instr.stderr
    instr_doc = json.loads(res_instr.stdout)
    assert instr_doc["result"]["status"] == "completed", instr_doc["result"]
    assert any(
        "UNIQUE_CLEANUP_INLINE_INSTR_MARKER" in text
        for req in fx.server.requests[req_before_instr:]
        for text in req.input_texts(role="developer")
    ), "inline instructions marker did not reach local Responses server"

    req_before_instr_file = len(fx.server.requests)
    res_instr_file = run_cli(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "--instructions-file",
            str(instr_file),
            "instr-probe-2",
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert res_instr_file.returncode == 0, res_instr_file.stderr
    instr_file_doc = json.loads(res_instr_file.stdout)
    assert instr_file_doc["result"]["status"] == "completed", instr_file_doc["result"]
    assert any(
        "UNIQUE_CLEANUP_FILE_INSTR_MARKER" in text
        for req in fx.server.requests[req_before_instr_file:]
        for text in req.input_texts(role="developer")
    ), "instructions-file marker did not reach local Responses server"
    assert (fx.codex_home / "config.toml").read_bytes() == config_before
    assert rollout_files(fx.codex_home) == {}

    # Subsequent plain exec (untraced probe) must not receive previous instruction markers.
    req_count_before = len(fx.server.requests)
    res_plain = run_cli(
        [
            "codex",
            "cli",
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "plain-probe",
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert res_plain.returncode == 0, res_plain.stderr
    assert json.loads(res_plain.stdout)["result"]["status"] == "completed"
    plain_requests = fx.server.requests[req_count_before:]
    assert_exec_context(plain_requests, model=fx.model, cwd=fx.project, writable=False)
    assert not list(alternate.iterdir())
    plain_reqs = str(plain_requests)
    assert "UNIQUE_CLEANUP_INLINE_INSTR_MARKER" not in plain_reqs
    assert "UNIQUE_CLEANUP_FILE_INSTR_MARKER" not in plain_reqs

    # 2b. --output-schema executes cleanly with --ephemeral/--skip-git-repo-check/--strict-config and zero residue.
    schema_path = fx.root / "cleanup_schema.json"
    schema_path.write_text(
        json.dumps(
            {
                "type": "object",
                "properties": {"ok": {"type": "boolean"}},
                "required": ["ok"],
                "additionalProperties": False,
            }
        ),
        encoding="utf-8",
    )
    fx.server.queue_text(json.dumps({"ok": True}))
    res_schema = run_cli(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "exec",
            "--output-schema",
            str(schema_path),
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "schema-cleanup-probe",
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert res_schema.returncode == 0, res_schema.stderr
    schema_doc = json.loads(res_schema.stdout)
    assert schema_doc["result"]["status"] == "completed", schema_doc["result"]
    assert json.loads(schema_doc["result"]["text"]) == {"ok": True}, schema_doc["result"]
    assert rollout_files(fx.codex_home) == {}
    assert set(fx.project.rglob("*")) == proj_before
    assert (fx.codex_home / "config.toml").read_bytes() == config_before

    # 3. Seed persistent peer and target threads via untraced native exec; exec.control.resume must not mutate peer rollout.
    res_peer = fx.exec("peer-thread-init", ephemeral=False, json_output=True)
    assert res_peer.returncode == 0, res_peer.stderr
    peer_tid, = [
        json.loads(line)["thread_id"]
        for line in res_peer.stdout.splitlines()
        if line.strip() and json.loads(line).get("type") == "thread.started"
    ]
    rollouts_after_peer = rollout_files(fx.codex_home)
    peer_rollouts = {k: v for k, v in rollouts_after_peer.items() if peer_tid in str(k)}
    assert peer_rollouts, f"expected peer rollout for {peer_tid}"

    res_target = fx.exec("target-thread-init", ephemeral=False, json_output=True)
    assert res_target.returncode == 0, res_target.stderr
    target_tid, = [
        json.loads(line)["thread_id"]
        for line in res_target.stdout.splitlines()
        if line.strip() and json.loads(line).get("type") == "thread.started"
    ]
    assert target_tid != peer_tid

    req_before_resume = len(fx.server.requests)
    res_resume = run_cli(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "exec",
            "--resume",
            target_tid,
            "--skip-git-repo-check",
            "--strict-config",
            "target-thread-resumed",
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert res_resume.returncode == 0, res_resume.stderr
    resume_doc = json.loads(res_resume.stdout)
    assert resume_doc["meta"] == {
        "harness": "codex",
        "namespace": "cli",
        "binding": "launch.exec",

        "outcome": "dispatched",
    }, resume_doc["meta"]
    assert resume_doc["result"]["thread_id"] == target_tid
    assert resume_doc["result"]["status"] == "completed"
    assert resume_doc["result"]["text"] == "cx-cli-exec-ok"
    resume_inputs = [
        t for req in fx.server.requests[req_before_resume:] for t in req.input_texts(role="user")
    ]
    assert any("target-thread-init" in t for t in resume_inputs), resume_inputs
    assert any("target-thread-resumed" in t for t in resume_inputs), resume_inputs
    assert not any("peer-thread-init" in t for t in resume_inputs), resume_inputs

    rollouts_after_resume = rollout_files(fx.codex_home)
    for k, v in peer_rollouts.items():
        assert rollouts_after_resume.get(k) == v, f"peer rollout {k} was mutated by resuming {target_tid}"

    # 4. Abrupt termination (SIGKILL) of an owned untraced cli exec process leaves no ephemeral rollout and allows clean recovery.
    rollouts_before_kill = set(rollout_files(fx.codex_home).keys())
    proc = subprocess.Popen(
        [
            binary,
            "codex",
            "cli",
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "abrupt-kill-probe",
        ],
        cwd=fx.project,
        env=fx.env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        start_new_session=True,
    )
    try:
        assert kill_arrived.wait(timeout=15.0), "abrupt-kill-probe did not reach local Responses server"
        assert proc.poll() is None, "cli exec exited before SIGKILL"
        os.killpg(proc.pid, signal.SIGKILL)
        rc = proc.wait(timeout=5)
        assert rc == -signal.SIGKILL, rc
    finally:
        kill_release.set()
        if proc.poll() is None:
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            proc.wait(timeout=5)
        for pipe in (proc.stdout, proc.stderr):
            if pipe is not None and not pipe.closed:
                pipe.close()

    assert set(rollout_files(fx.codex_home).keys()) == rollouts_before_kill

    res_after_kill = run_cli(
        [
            "codex",
            "cli",
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "fresh-after-kill",
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert res_after_kill.returncode == 0, res_after_kill.stderr
    assert json.loads(res_after_kill.stdout)["result"]["status"] == "completed"

    # 5. Ephemeral loopback failure emits machine-readable failure JSON with nonzero status and zero residue.
    res_fail = run_cli(
        [
            "codex",
            "cli",
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "loopback-cleanup-fail-probe",
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert res_fail.returncode != 0
    fail_doc = json.loads(res_fail.stdout)
    assert fail_doc["meta"]["outcome"] == "unknown", fail_doc["meta"]
    assert fail_doc["result"]["status"] == "failed", fail_doc["result"]
    assert fail_doc["result"]["exit_code"] != 0, fail_doc["result"]
    assert fail_doc["result"]["error"]["kind"] == "turn_failed", fail_doc["result"]["error"]
    assert any(ev.get("type") == "turn.failed" for ev in fail_doc["result"]["events"])

    assert set(rollout_files(fx.codex_home).keys()) == rollouts_before_kill
    assert set(fx.project.rglob("*")) == proj_before
    assert (fx.codex_home / "config.toml").read_bytes() == config_before
    assert not (fx.codex_home / "auth.json").exists()
    assert not fx.server.unexpected_requests

    # Verify trace receipts came only from the 5 cleanup-verified invocations.
    records = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
    assert all(r["binding"] == "launch.exec" and r["outcome"] == "dispatched" for r in records), records
    observed_controls = [tuple(r.get("controls", [])) for r in records]
    assert observed_controls == [
        (
            "launch.exec.model",
            "launch.exec.sandbox",
            "launch.exec.cd",
            "launch.exec.ephemeral",
            "launch.exec.skip_git_repo_check",
            "launch.exec.strict_config",
        ),
        (
            "launch.exec.instructions",
            "launch.exec.ephemeral",
            "launch.exec.skip_git_repo_check",
            "launch.exec.strict_config",
        ),
        (
            "launch.exec.instructions-file",
            "launch.exec.ephemeral",
            "launch.exec.skip_git_repo_check",
            "launch.exec.strict_config",
        ),
        (
            "launch.exec.output_schema",
            "launch.exec.ephemeral",
            "launch.exec.skip_git_repo_check",
            "launch.exec.strict_config",
        ),
        ("exec.control.resume", "launch.exec.skip_git_repo_check", "launch.exec.strict_config"),
    ], records
