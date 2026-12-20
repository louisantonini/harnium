"""Scoped Codex read-only collaborationMode/list verification over disposable stdio App Server."""

MEMBERS = ['protocol.collaboration_mode.list']

import json
from pathlib import Path
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
import codex_fixture

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None


def run_cli(args, *, env, cwd):
    return subprocess.run(
        [binary, *args],
        cwd=cwd,
        env=env,
        timeout=30,
        capture_output=True,
        text=True,
    )


def assert_preset_shape(preset):
    assert isinstance(preset, dict), preset
    assert set(preset.keys()) >= {"name", "mode", "model", "reasoning_effort"}, preset
    assert isinstance(preset["name"], str) and preset["name"], preset
    assert preset["mode"] is None or preset["mode"] in ("plan", "default"), preset
    assert preset["model"] is None or (isinstance(preset["model"], str) and preset["model"]), preset
    assert preset["reasoning_effort"] is None or (
        isinstance(preset["reasoning_effort"], str) and preset["reasoning_effort"]
    ), preset


def probe_raw_without_experimental_api(*, env, cwd):
    """Confirm real Codex 0.179.0 rejects collaborationMode/list without experimentalApi."""
    proc = subprocess.Popen(
        ["codex", "app-server", "--listen", "stdio://"],
        cwd=cwd,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        text=True,
    )
    assert proc.stdin is not None and proc.stdout is not None
    try:
        proc.stdin.write(
            json.dumps(
                {
                    "id": 1,
                    "method": "initialize",
                    "params": {
                        "clientInfo": {
                            "name": "harnctl-test",
                            "title": "harnctl-test",
                            "version": "0.1.0",
                        },
                        "capabilities": {"experimentalApi": False},
                    },
                }
            )
            + "\n"
        )
        proc.stdin.flush()
        while True:
            line = proc.stdout.readline()
            assert line, "EOF waiting for initialize response"
            msg = json.loads(line)
            if msg.get("id") == 1:
                assert "result" in msg, msg
                break

        proc.stdin.write(json.dumps({"method": "initialized"}) + "\n")
        proc.stdin.write(
            json.dumps({"id": 2, "method": "collaborationMode/list", "params": {}}) + "\n"
        )
        proc.stdin.flush()
        while True:
            line = proc.stdout.readline()
            assert line, "EOF waiting for collaborationMode/list error"
            msg = json.loads(line)
            if msg.get("id") == 2:
                return msg
    finally:
        try:
            proc.stdin.close()
        except OSError:
            pass
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()


# 1. Real Codex 0.179.0 read-only collaborationMode/list in an isolated local-only fixture.
with codex_fixture.CodexFixture() as fixture:
    proj = fixture.root / "proj"
    proj_link = fixture.root / "proj-link"
    regular_file = fixture.root / "not-a-dir.txt"
    proj.mkdir()
    proj_link.symlink_to(proj)
    regular_file.write_text("file", encoding="utf-8")

    trace_file = trace_arg if trace_arg is not None else fixture.root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    # Help output works without spawning app-server.
    help_res = run_cli(["codex", "app-server", "collaboration-mode", "list", "--help"], env=fixture.env, cwd=proj)
    assert help_res.returncode == 0, help_res.stderr
    assert "Usage: app-server collaboration-mode list" in help_res.stdout
    assert "--project <DIR>" in help_res.stdout
    assert not help_res.stderr

    # Capabilities discovery advertises protocol.collaboration_mode.list accurately.
    caps = run_cli(["codex", "capabilities"], env=fixture.env, cwd=proj)
    assert caps.returncode == 0, caps.stderr
    caps_res = json.loads(caps.stdout)["result"]
    assert caps_res["commands"]["app-server collaboration-mode list"] == "protocol.collaboration_mode.list"
    entry = caps_res["reference"]["protocol.collaboration_mode.list"]
    assert entry["implemented"] is True
    assert entry["verified"] is True
    assert entry["available"] is True
    assert entry["requires_instance"] is False
    assert entry["interface"] == "App Server (stdio)"

    # Positive: default collaboration mode preset listing with trace receipt.
    default_run = run_cli(
        ["codex", f"--trace={trace_file}", "app-server", "collaboration-mode", "list"],
        env=fixture.env,
        cwd=proj,
    )
    assert default_run.returncode == 0, default_run.stderr
    assert not default_run.stderr
    default_json = json.loads(default_run.stdout)
    assert default_json["meta"] == dict(
        harness="codex",
        capability="protocol.collaboration_mode.list",
        implementation="app-server",
        outcome="observed",
    )
    presets = default_json["result"]["data"]
    assert isinstance(presets, list) and len(presets) >= 2, presets
    for preset in presets:
        assert_preset_shape(preset)
    by_mode = {preset["mode"]: preset for preset in presets}
    assert "plan" in by_mode and "default" in by_mode, presets
    assert by_mode["plan"] == {
        "name": "Plan",
        "mode": "plan",
        "model": None,
        "reasoning_effort": "medium",
    }
    assert by_mode["default"] == {
        "name": "Default",
        "mode": "default",
        "model": None,
        "reasoning_effort": None,
    }
    names = [preset["name"] for preset in presets]
    assert len(names) == len(set(names)), presets

    # Positive: explicit --project and symlinked --project return identical presets offline.
    for extra_args in (
        ["--project", str(proj)],
        ["--project", str(proj_link)],
    ):
        res = run_cli(
            ["codex", "app-server", "collaboration-mode", "list", *extra_args],
            env=fixture.env,
            cwd=fixture.root,
        )
        assert res.returncode == 0, (extra_args, res.stderr)
        assert not res.stderr
        parsed = json.loads(res.stdout)
        assert parsed["meta"] == default_json["meta"]
        assert parsed["result"]["data"] == presets

    # Verify experimentalApi gating is actually enforced by Codex 0.179.0.
    non_exp = probe_raw_without_experimental_api(env=fixture.env, cwd=proj)
    assert "error" in non_exp, non_exp
    assert non_exp["error"]["code"] == -32600, non_exp
    assert "experimentalApi" in non_exp["error"]["message"], non_exp

    # Negative: bad --project paths and unexpected arguments fail cleanly.
    for bad in (
        ["app-server", "collaboration-mode", "list", "--project", ""],
        ["app-server", "collaboration-mode", "list", "--project", str(fixture.root / "missing-dir")],
        ["app-server", "collaboration-mode", "list", "--project", str(regular_file)],
        ["app-server", "collaboration-mode", "list", "--unknown-flag"],
        ["app-server", "collaboration-mode", "list", "unexpected-positional"],
    ):
        res = run_cli(["codex", *bad], env=fixture.env, cwd=proj)
        assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout, res.stderr)

    # Confirm zero external/mock network traffic was required.
    assert fixture.server.requests == [], fixture.server.requests

    # Confirm trace file contains observed receipt.
    lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
    assert default_json["meta"] in lines


# 2. Version gating with a controlled mock codex binary (0.178.0): must reject before spawning app-server.
with tempfile.TemporaryDirectory() as tmp:
    work = Path(tmp).resolve()
    proj = work / "proj"
    proj.mkdir()
    calls = work / "calls.jsonl"
    fake = work / "codex"
    fake.write_text(
        f"""#!{sys.executable}
import json, sys
if sys.argv[1:] == ["--version"]:
    print("codex-cli 0.178.0")
    sys.exit(0)
with open({str(calls)!r}, "a") as fh:
    fh.write(json.dumps(sys.argv[1:]) + "\\n")
sys.exit(99)
"""
    )
    fake.chmod(0o700)
    env = dict(PATH=str(work), HOME=str(work), CODEX_HOME=str(work))

    gated = run_cli(["codex", "app-server", "collaboration-mode", "list"], env=env, cwd=proj)
    assert gated.returncode != 0 and not gated.stdout
    assert not calls.exists(), "version-gated collaboration-mode list must not spawn codex app-server"

print("Codex read-only collaborationMode/list presets, experimentalApi gating, and negative paths passed.")
