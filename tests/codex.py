"""Scoped Codex adapter verification: discovery, version gating, help, and trace."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None


def run_cli(args, *, env, cwd):
    return subprocess.run(
        [binary, *args],
        cwd=cwd,
        env=env,
        timeout=20,
        capture_output=True,
        text=True,
    )


# 1. Real Codex CLI discovery, help, and trace in an isolated environment.
with tempfile.TemporaryDirectory() as tmp:
    home = Path(tmp)
    codex_home = home / ".codex"
    codex_home.mkdir()
    env = dict(PATH=os.environ["PATH"], HOME=str(home), CODEX_HOME=str(codex_home))

    # Root help lists both harnesses.
    root_help = run_cli(["--help"], env=env, cwd=home)
    assert root_help.returncode == 0, root_help.stderr
    assert "claude" in root_help.stdout and "codex" in root_help.stdout
    assert not root_help.stderr

    # Harness help lists capabilities and emits no trace.
    codex_help = run_cli(["codex", "--trace", "--help"], env=env, cwd=home)
    assert codex_help.returncode == 0, codex_help.stderr
    assert "harnctl codex" in codex_help.stdout
    assert "capabilities" in codex_help.stdout
    assert not codex_help.stderr

    # Command help prints clap usage and emits no trace.
    cap_help = run_cli(["codex", "--trace", "capabilities", "--help"], env=env, cwd=home)
    assert cap_help.returncode == 0, cap_help.stderr
    assert "Usage: capabilities" in cap_help.stdout
    assert not cap_help.stderr

    # Unknown command fails cleanly.
    unknown = run_cli(["codex", "nonexistent"], env=env, cwd=home)
    assert unknown.returncode != 0 and "unknown command" in unknown.stderr

    # Real codex capabilities with --trace to stderr.
    traced = run_cli(["codex", "--trace", "capabilities"], env=env, cwd=home)
    assert traced.returncode == 0, traced.stderr
    payload = json.loads(traced.stdout)
    assert payload["meta"] == dict(
        harness="codex", capability="capabilities", implementation="cli", outcome="observed"
    )
    assert json.loads(traced.stderr.strip()) == payload["meta"]

    res = payload["result"]
    assert res["harness"] == "codex"
    assert res["installed_version"] == "0.179.0"
    assert res["reference_version"] == "0.179.0"
    assert res["version_match"] is True
    assert res["counts"]["commands"] == 1
    assert res["counts"]["implemented"] == 1
    assert res["counts"]["verified"] == 1
    assert res["reference"]["capabilities"]["implemented"] is True
    assert res["reference"]["capabilities"]["verified"] is True
    assert res["reference"]["capabilities"]["available"] is True
    assert res["reference"]["launch.exec"]["implemented"] is False
    assert res["reference"]["launch.exec"]["verified"] is False
    assert res["reference"]["launch.exec"]["available"] is False
    assert set(res["groups"].keys()) == {
        "adapter",
        "launch",
        "protocol",
        "hooks",
        "session",
        "interactive",
        "subagents",
    }

    # --trace=PATH appends the JSON receipt to a file.
    trace_file = trace_arg if trace_arg is not None else home / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)
    to_file = run_cli(["codex", f"--trace={trace_file}", "capabilities"], env=env, cwd=home)
    assert to_file.returncode == 0, to_file.stderr
    assert not to_file.stderr
    lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
    assert payload["meta"] in lines

# 2. Version gating with a controlled mock codex executable.
with tempfile.TemporaryDirectory() as tmp:
    work = Path(tmp)
    fake = work / "codex"
    fake.write_text("#!/bin/sh\necho 'codex-cli 0.178.0'\n")
    fake.chmod(0o700)
    env = dict(PATH=str(work), HOME=str(work), CODEX_HOME=str(work))

    gated = run_cli(["codex", "--trace", "capabilities"], env=env, cwd=work)
    assert gated.returncode == 0, gated.stderr
    gated_payload = json.loads(gated.stdout)
    assert json.loads(gated.stderr.strip()) == gated_payload["meta"]
    gated_res = gated_payload["result"]
    assert gated_res["installed_version"] == "0.178.0"
    assert gated_res["version_match"] is False
    assert gated_res["counts"]["verified"] == 0
    assert gated_res["reference"]["capabilities"]["verified"] is False

    # Unrecognized version fails and records unknown trace outcome.
    fake.write_text("#!/bin/sh\necho 'garbage output string'\n")
    bad = run_cli(["codex", "--trace", "capabilities"], env=env, cwd=work)
    assert bad.returncode != 0 and not bad.stdout
    trace_lines = [l for l in bad.stderr.splitlines() if l.startswith("{")]
    assert len(trace_lines) == 1
    assert json.loads(trace_lines[0]) == dict(
        harness="codex", capability="capabilities", implementation="cli", outcome="unknown"
    )

print("Codex capabilities discovery, version gating, help, and trace passed.")
