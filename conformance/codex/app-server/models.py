"""Scoped Codex read-only model/list verification over disposable stdio App Server."""

MEMBERS = ['protocol.model.list']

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


def assert_model_shape(model, *, allow_hidden):
    assert isinstance(model["id"], str) and model["id"]
    assert isinstance(model["model"], str) and model["model"]
    assert isinstance(model["displayName"], str)
    assert isinstance(model["description"], str)
    assert isinstance(model["hidden"], bool)
    if not allow_hidden:
        assert model["hidden"] is False, model["id"]
    assert isinstance(model["isDefault"], bool)
    assert isinstance(model["defaultReasoningEffort"], str)
    assert isinstance(model["inputModalities"], list)
    assert all(isinstance(m, str) for m in model["inputModalities"])

    efforts = model["supportedReasoningEfforts"]
    assert isinstance(efforts, list)
    for effort in efforts:
        assert isinstance(effort, dict)
        assert isinstance(effort["reasoningEffort"], str) and effort["reasoningEffort"]
        assert isinstance(effort["description"], str)


# 1. Real Codex 0.179.0 read-only model/list in an isolated local-only provider fixture.
extra_provider = """
[model_providers.local_alt]
name = "Local Alternate Provider"
base_url = "http://127.0.0.1:1/v1"
wire_api = "responses"
requires_openai_auth = false
supports_websockets = false
request_max_retries = 0
stream_max_retries = 0
"""

with codex_fixture.CodexFixture(extra_config=extra_provider) as fixture:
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
    help_res = run_cli(["codex", "app-server", "model", "list", "--help"], env=fixture.env, cwd=proj)
    assert help_res.returncode == 0, help_res.stderr
    assert "--provider <PROVIDER>" in help_res.stdout
    assert "--limit <COUNT>" in help_res.stdout
    assert "--cursor <CURSOR>" in help_res.stdout
    assert "--include-hidden" in help_res.stdout
    assert "--project <DIR>" in help_res.stdout
    assert not help_res.stderr

    # Capabilities discovery advertises protocol.model.list accurately.
    caps = run_cli(["codex", "capabilities"], env=fixture.env, cwd=proj)
    assert caps.returncode == 0, caps.stderr
    caps_res = json.loads(caps.stdout)["result"]
    assert caps_res["commands"]["app-server model list"] == "protocol.model.list"
    entry = caps_res["reference"]["protocol.model.list"]
    assert entry["implemented"] is True
    assert entry["verified"] is True
    assert entry["available"] is True
    assert entry["requires_instance"] is False
    assert entry["interface"] == "App Server (stdio)"

    # Positive: default model list with trace receipt.
    default_run = run_cli(
        ["codex", f"--trace={trace_file}", "app-server", "model", "list"],
        env=fixture.env,
        cwd=proj,
    )
    assert default_run.returncode == 0, default_run.stderr
    default_json = json.loads(default_run.stdout)
    assert default_json["meta"] == dict(
        harness="codex",
        capability="protocol.model.list",
        implementation="app-server",
        outcome="observed",
    )
    default_result = default_json["result"]
    visible_models = default_result["data"]
    assert len(visible_models) >= 3, len(visible_models)
    assert default_result["nextCursor"] is None
    for model in visible_models:
        assert_model_shape(model, allow_hidden=False)
    assert any(model["isDefault"] for model in visible_models)
    assert any(len(model["supportedReasoningEfforts"]) > 0 for model in visible_models)
    visible_ids = [model["id"] for model in visible_models]
    assert len(visible_ids) == len(set(visible_ids))

    # Positive: cursor pagination walks the full visible catalog deterministically.
    paged_ids = []
    cursor = None
    pages = 0
    while True:
        cmd = ["codex", "app-server", "model", "list", "--limit", "2"]
        if cursor is not None:
            cmd.extend(["--cursor", cursor])
        page_run = run_cli(cmd, env=fixture.env, cwd=proj)
        assert page_run.returncode == 0, page_run.stderr
        page_json = json.loads(page_run.stdout)
        page_data = page_json["result"]["data"]
        assert 1 <= len(page_data) <= 2
        for model in page_data:
            assert_model_shape(model, allow_hidden=False)
            paged_ids.append(model["id"])
        pages += 1
        cursor = page_json["result"]["nextCursor"]
        if cursor is None:
            break
        assert isinstance(cursor, str) and cursor
        assert pages < 50, "pagination did not terminate"
    assert pages >= 2
    assert paged_ids == visible_ids

    # Positive: --include-hidden returns hidden models as well and paginates across them.
    hidden_run = run_cli(
        ["codex", "app-server", "model", "list", "--include-hidden"],
        env=fixture.env,
        cwd=proj,
    )
    assert hidden_run.returncode == 0, hidden_run.stderr
    hidden_models = json.loads(hidden_run.stdout)["result"]["data"]
    assert len(hidden_models) > len(visible_models)
    assert any(model["hidden"] is True for model in hidden_models)
    for model in hidden_models:
        assert_model_shape(model, allow_hidden=True)
    all_ids = [model["id"] for model in hidden_models]

    paged_all_ids = []
    cursor = None
    while True:
        cmd = ["codex", "app-server", "model", "list", "--include-hidden", "--limit", "4"]
        if cursor is not None:
            cmd.extend(["--cursor", cursor])
        page_run = run_cli(cmd, env=fixture.env, cwd=proj)
        assert page_run.returncode == 0, page_run.stderr
        res = json.loads(page_run.stdout)["result"]
        assert 1 <= len(res["data"]) <= 4
        paged_all_ids.extend(model["id"] for model in res["data"])
        cursor = res["nextCursor"]
        if cursor is None:
            break
    assert paged_all_ids == all_ids

    # Positive: explicit local-only --provider and explicit/symlinked --project work offline.
    for extra_args in (
        ["--provider", "local", "--limit", "2"],
        ["--provider", "local_alt", "--limit", "2"],
        ["--project", str(proj), "--limit", "2"],
        ["--project", str(proj_link), "--limit", "2"],
    ):
        res = run_cli(["codex", "app-server", "model", "list", *extra_args], env=fixture.env, cwd=fixture.root)
        assert res.returncode == 0, (extra_args, res.stderr)
        parsed = json.loads(res.stdout)
        assert len(parsed["result"]["data"]) == 2
        assert parsed["result"]["nextCursor"] == "2"

    # Negative: unknown provider, invalid/out-of-bounds cursors, invalid limits, bad project paths.
    for bad in (
        ["app-server", "model", "list", "--provider", "nonexistent-provider"],
        ["app-server", "model", "list", "--provider", ""],
        ["app-server", "model", "list", "--provider", "bad provider"],
        ["app-server", "model", "list", "--cursor", ""],
        ["app-server", "model", "list", "--cursor", "not-a-number"],
        ["app-server", "model", "list", "--cursor", "99999"],
        ["app-server", "model", "list", "--limit", "0"],
        ["app-server", "model", "list", "--limit", "abc"],
        ["app-server", "model", "list", "--project", str(fixture.root / "missing-dir")],
        ["app-server", "model", "list", "--project", str(regular_file)],
    ):
        res = run_cli(["codex", *bad], env=fixture.env, cwd=proj)
        assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stdout, res.stderr)

    # Confirm zero external/mock network traffic was required for local catalog listing.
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

    gated = run_cli(["codex", "app-server", "model", "list"], env=env, cwd=proj)
    assert gated.returncode != 0 and not gated.stdout
    assert not calls.exists(), "version-gated model list must not spawn codex app-server"

print("Codex read-only model/list pagination, reasoning efforts, local provider, and negative paths passed.")
