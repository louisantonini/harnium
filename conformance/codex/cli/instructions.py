"""Scoped Codex base/system instructions verification via non-interactive exec and local Responses fixture."""

MEMBERS = ['launch.exec.instructions', 'launch.exec.instructions-file']

import json
from pathlib import Path
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import codex_fixture as fx_mod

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


def first_message_text(req):
    for item in req.body.get("input", []):
        if isinstance(item, dict) and item.get("type") == "message":
            texts = [
                span.get("text")
                for span in item.get("content", [])
                if isinstance(span, dict) and span.get("type") == "input_text"
            ]
            return item.get("role"), "\n".join(t for t in texts if isinstance(t, str))
    return None, None


# 1. Real Codex 0.179.0 non-interactive exec with base/system instructions against local fake Responses server.
with fx_mod.CodexFixture(default_text="local-instructions-ok") as fx:
    trace_file = trace_arg if trace_arg is not None else fx.root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    exec_help = run_cli(["codex", "--trace", "cli", "exec", "--help"], env=fx.env, cwd=fx.project)
    assert exec_help.returncode == 0, exec_help.stderr
    for flag in ("--instructions <TEXT>", "--instructions-file <FILE>"):
        assert flag in exec_help.stdout, (flag, exec_help.stdout)
    assert not exec_help.stderr

    caps = run_cli(["codex", "bindings"], env=fx.env, cwd=fx.project)
    assert caps.returncode == 0, caps.stderr
    caps_res = json.loads(caps.stdout)["result"]
    instr_ref = caps_res["interfaces"]["cli"]["launch.exec.instructions"]
    assert instr_ref["implemented"] is True, instr_ref
    assert instr_ref["available"] is True, instr_ref
    assert instr_ref["command"] == "cli exec", instr_ref
    assert instr_ref["parameter"] == "instructions", instr_ref

    # Baseline exec without --instructions carries Codex's default base instructions at input[0].
    baseline = run_cli(
        [
            "codex",
            "cli",
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "--sandbox",
            "read-only",
            "baseline-probe",
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert baseline.returncode == 0, (baseline.returncode, baseline.stderr, baseline.stdout)
    base_role, base_text = first_message_text(fx.server.requests[0])
    assert base_role == "developer", (base_role, base_text)
    assert "You are a coding agent running in the Codex CLI" in base_text, base_text[:120]

    # Inline --instructions with TOML-sensitive syntax replaces base instructions at input[0].
    inline_marker = 'true\nline2 = "quoted" [sec] # hash \\ slash BASE_SYS_INLINE_MARKER'
    fx.server.queue_text("inline-instructions-ok")
    res_inline = run_cli(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "exec",
            "--instructions",
            inline_marker,
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "--sandbox",
            "read-only",
            "inline-user-probe",
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert res_inline.returncode == 0, (res_inline.returncode, res_inline.stderr, res_inline.stdout)
    inline_payload = json.loads(res_inline.stdout)
    expected_trace = dict(
        harness="codex",
        namespace="cli", binding="launch.exec",
        implementation="cli",
        outcome="dispatched",
        controls=["launch.exec.instructions"],
    )
    assert inline_payload["meta"] == dict(
        harness="codex",
        namespace="cli", binding="launch.exec",
        implementation="cli",
        outcome="dispatched",
    ), inline_payload["meta"]
    assert inline_payload["result"]["text"] == "inline-instructions-ok"

    req_inline = fx.server.requests[1]
    inline_role, inline_first = first_message_text(req_inline)
    assert inline_role == "developer", (inline_role, inline_first)
    assert inline_first == inline_marker, repr(inline_first)
    assert "You are a coding agent running in the Codex CLI" not in inline_first
    assert not any("BASE_SYS_INLINE_MARKER" in t for t in req_inline.input_texts(role="user")), (
        req_inline.input_texts(role="user")
    )
    assert any("inline-user-probe" in t for t in req_inline.input_texts(role="user")), (
        req_inline.input_texts(role="user")
    )

    trace_lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
    assert expected_trace in trace_lines, trace_lines

    # --instructions-file composes with --cd (relative path resolved from caller cwd), --model, --output-schema.
    subdir = fx.project / "workdir"
    subdir.mkdir()
    instr_file = fx.project / "system_instructions.txt"
    file_marker = "FILE_BASE_SYS_MARKER\nRespond concisely in JSON."
    instr_file.write_text(file_marker + "\n", encoding="utf-8")

    schema_path = fx.root / "schema.json"
    schema_obj = {
        "type": "object",
        "properties": {"status": {"type": "string"}},
        "required": ["status"],
        "additionalProperties": False,
    }
    schema_path.write_text(json.dumps(schema_obj), encoding="utf-8")
    fx.server.queue_text(json.dumps({"status": "ok"}))

    res_file = run_cli(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "exec",
            "--model",
            "gpt-local-instr",
            "--cd",
            str(subdir),
            "--output-schema",
            str(schema_path),
            "--instructions-file",
            "system_instructions.txt",
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "--sandbox",
            "read-only",
            "file-user-probe",
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert res_file.returncode == 0, (res_file.returncode, res_file.stderr, res_file.stdout)
    file_result = json.loads(res_file.stdout)["result"]
    assert json.loads(file_result["text"]) == {"status": "ok"}, file_result

    req_file = fx.server.requests[2]
    assert req_file.body.get("model") == "gpt-local-instr", req_file.body
    assert req_file.body.get("text", {}).get("format", {}).get("schema") == schema_obj
    file_role, file_first = first_message_text(req_file)
    assert file_role == "developer", (file_role, file_first)
    assert file_first == file_marker, repr(file_first)
    assert "You are a coding agent running in the Codex CLI" not in file_first
    assert not any("FILE_BASE_SYS_MARKER" in t for t in req_file.input_texts(role="user"))
    assert any("file-user-probe" in t for t in req_file.input_texts(role="user"))
    assert not fx.server.unexpected_requests, fx.server.unexpected_requests

# 2. Pre-spawn validation guards and version gating via mock codex.
with tempfile.TemporaryDirectory(prefix="harnctl-codex-instr-mock-") as tmp:
    work = Path(tmp).resolve()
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
sys.exit(0)
""",
        encoding="utf-8",
    )
    fake.chmod(0o700)
    env = dict(PATH=str(work), HOME=str(work), CODEX_HOME=str(work))

    gated = run_cli(["codex", "bindings"], env=env, cwd=work)
    assert gated.returncode == 0, gated.stderr
    gated_res = json.loads(gated.stdout)["result"]
    assert gated_res["version_match"] is False
    gated_instr = gated_res["interfaces"]["cli"]["launch.exec.instructions"]
    assert gated_instr["implemented"] is True
    assert gated_instr["available"] is True
    assert "verified" not in gated_instr

    empty_file = work / "empty.txt"
    empty_file.write_text("  \n\t ", encoding="utf-8")
    valid_file = work / "valid.txt"
    valid_file.write_text("Valid base instructions", encoding="utf-8")

    for bad in (
        ["cli", "exec", "--instructions", "", "hi"],
        ["cli", "exec", "--instructions", "   \n ", "hi"],
        ["cli", "exec", "--instructions-file", "", "hi"],
        ["cli", "exec", "--instructions-file", str(work), "hi"],
        ["cli", "exec", "--instructions-file", str(work / "missing.txt"), "hi"],
        ["cli", "exec", "--instructions-file", str(empty_file), "hi"],
        ["cli", "exec", "--instructions", "inline", "--instructions-file", str(valid_file), "hi"],
    ):
        failed = run_cli(["codex", *bad], env=env, cwd=work)
        assert failed.returncode != 0 and not failed.stdout, (bad, failed.returncode, failed.stderr)
    assert not calls.exists(), "invalid instructions arguments must fail before spawning codex"

print("Codex base/system instructions delivery, composition, guards, and version gating passed.")
