"""Scoped Codex exec verification: typed non-interactive prompt and structured JSON result."""

MEMBERS = ['launch.exec']

import json
import os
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


# 1. Real Codex 0.179.0 non-interactive exec against the isolated local fake Responses server.
with fx_mod.CodexFixture(default_text="local-exec-ok") as fx:
    trace_file = trace_arg if trace_arg is not None else fx.root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    # Help output lists cli exec and emits no trace.
    codex_help = run_cli(["codex", "--trace", "--help"], env=fx.env, cwd=fx.project)
    assert codex_help.returncode == 0, codex_help.stderr
    assert "cli exec" in codex_help.stdout
    assert not codex_help.stderr

    exec_help = run_cli(["codex", "--trace", "cli", "exec", "--help"], env=fx.env, cwd=fx.project)
    assert exec_help.returncode == 0, exec_help.stderr
    assert "Usage: cli exec" in exec_help.stdout
    for flag in (
        "--model <MODEL>",
        "--sandbox <MODE>",
        "--cd <DIR>",
        "--output-schema <FILE>",
        "--ephemeral",
        "--skip-git-repo-check",
        "--strict-config",
        "<PROMPT>",
    ):
        assert flag in exec_help.stdout, (flag, exec_help.stdout)
    assert not exec_help.stderr

    # Capabilities report advertises launch.exec with submit/json contract.
    caps = run_cli(["codex", "bindings"], env=fx.env, cwd=fx.project)
    assert caps.returncode == 0, caps.stderr
    caps_res = json.loads(caps.stdout)["result"]
    assert caps_res["commands"]["cli exec"] == "launch.exec"
    exec_ref = caps_res["interfaces"]["cli"]["launch.exec"]
    assert exec_ref["implemented"] is True
    assert exec_ref["available"] is True
    assert exec_ref["command"] == "cli exec"
    assert exec_ref["contract"]["effect"] == "submit"
    assert exec_ref["contract"]["output"]["mode"] == "json"

    # Basic typed non-interactive exec roundtrip with trace to file.
    probe = "harnctl-codex-exec-basic-probe"
    res = run_cli(
        [
            "codex",
            f"--trace={trace_file}",
            "cli",
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "--sandbox",
            "read-only",
            probe,
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert res.returncode == 0, (res.returncode, res.stderr, res.stdout)
    payload = json.loads(res.stdout)
    expected_meta = dict(
        harness="codex",
        namespace="cli", binding="launch.exec",
        implementation="cli",
        outcome="dispatched",
    )
    assert payload["meta"] == expected_meta, payload["meta"]

    body = payload["result"]
    assert isinstance(body["thread_id"], str) and body["thread_id"], body
    assert body["status"] == "completed", body
    assert body["text"] == "local-exec-ok", body
    assert isinstance(body["message_id"], str) and body["message_id"], body
    assert body["phase"] is None or isinstance(body["phase"], str), body
    assert body["messages"] == [
        {"id": body["message_id"], "text": "local-exec-ok", "phase": body["phase"]}
    ], body["messages"]
    assert body["usage"]["input_tokens"] == 8, body["usage"]
    assert body["usage"]["output_tokens"] == 1, body["usage"]
    event_types = [ev["type"] for ev in body["events"]]
    assert "thread.started" in event_types and "turn.completed" in event_types, event_types

    assert not fx.server.unexpected_requests, fx.server.unexpected_requests
    assert len(fx.server.requests) == 1, len(fx.server.requests)
    req1 = fx.server.requests[0]
    assert req1.body.get("model") == fx_mod.DEFAULT_MODEL, req1.body
    assert any(probe in text for text in req1.input_texts(role="user")), req1.input_texts()
    assert "authorization" not in req1.headers, req1.headers
    assert not (fx.codex_home / "auth.json").exists()

    trace_lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
    assert dict(expected_meta, controls=[]) in trace_lines, trace_lines

    # Typed --model, --cd, and --output-schema options reach Codex and return structured text.
    subdir = fx.project / "sub"
    subdir.mkdir()
    schema_path = fx.root / "schema.json"
    schema_obj = {
        "type": "object",
        "properties": {"answer": {"type": "string"}},
        "required": ["answer"],
        "additionalProperties": False,
    }
    schema_path.write_text(json.dumps(schema_obj), encoding="utf-8")
    structured_reply = json.dumps({"answer": "42"})
    fx.server.queue_text(structured_reply)

    res_schema = run_cli(
        [
            "codex",
            "cli",
            "exec",
            "--model",
            "gpt-local-exec",
            "--cd",
            str(subdir),
            "--output-schema",
            str(schema_path),
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "--sandbox",
            "read-only",
            "return json answer",
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert res_schema.returncode == 0, (res_schema.returncode, res_schema.stderr, res_schema.stdout)
    schema_body = json.loads(res_schema.stdout)["result"]
    assert schema_body["text"] == structured_reply, schema_body
    assert json.loads(schema_body["text"]) == {"answer": "42"}
    req2 = fx.server.requests[1]
    assert req2.body.get("model") == "gpt-local-exec", req2.body
    assert req2.body.get("text", {}).get("format", {}).get("schema") == schema_obj, req2.body.get("text")

    # Prompts matching Codex subcommands (`resume`) or flags (`--version`) are never misparsed.
    fx.server.queue_text("subcommand-word-ok")
    res_resume_word = run_cli(
        [
            "codex",
            "cli",
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "--sandbox",
            "read-only",
            "resume",
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert res_resume_word.returncode == 0, (res_resume_word.returncode, res_resume_word.stderr)
    assert json.loads(res_resume_word.stdout)["result"]["text"] == "subcommand-word-ok"
    assert any("resume" in text for text in fx.server.requests[2].input_texts(role="user"))

    fx.server.queue_text("flag-word-ok")
    res_flag_word = run_cli(
        [
            "codex",
            "cli",
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "--sandbox",
            "read-only",
            "--",
            "--version",
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert res_flag_word.returncode == 0, (res_flag_word.returncode, res_flag_word.stderr)
    assert json.loads(res_flag_word.stdout)["result"]["text"] == "flag-word-ok"
    assert any("--version" in text for text in fx.server.requests[3].input_texts(role="user"))

    # Multi-message assistant turn preserves all completed agent_message items in order.
    fx.server.queue_response(
        [
            fx_mod.ev_response_created("resp_multi_1"),
            fx_mod.ev_message_item_added("msg_multi_1", ""),
            fx_mod.ev_output_text_delta("step one"),
            fx_mod.ev_assistant_message("step one", "msg_multi_1"),
            fx_mod.ev_message_item_added("msg_multi_2", ""),
            fx_mod.ev_output_text_delta("final step"),
            fx_mod.ev_assistant_message("final step", "msg_multi_2"),
            fx_mod.ev_completed("resp_multi_1", input_tokens=14, output_tokens=5),
        ]
    )
    res_multi = run_cli(
        [
            "codex",
            "cli",
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--strict-config",
            "--sandbox",
            "read-only",
            "multi-message-probe",
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert res_multi.returncode == 0, (res_multi.returncode, res_multi.stderr)
    multi_body = json.loads(res_multi.stdout)["result"]
    assert [m["text"] for m in multi_body["messages"]] == ["step one", "final step"], multi_body["messages"]
    assert multi_body["text"] == "final step"
    assert multi_body["message_id"] == multi_body["messages"][-1]["id"]
    assert multi_body["usage"]["input_tokens"] == 14
    assert multi_body["usage"]["output_tokens"] == 5
    assert not fx.server.unexpected_requests, fx.server.unexpected_requests

# 2. Pre-spawn validation guards, version gating, and fail-closed stream error handling via mock codex.
with tempfile.TemporaryDirectory(prefix="harnctl-codex-exec-mock-") as tmp:
    work = Path(tmp).resolve()
    calls = work / "calls.jsonl"
    mode_file = work / "mode.txt"
    fake = work / "codex"
    fake.write_text(
        f"""#!{sys.executable}
import json, sys
from pathlib import Path
if sys.argv[1:] == ["--version"]:
    print("codex-cli 0.178.0")
    sys.exit(0)
with open({str(calls)!r}, "a") as fh:
    fh.write(json.dumps(sys.argv[1:]) + "\\n")
mode = Path({str(mode_file)!r}).read_text().strip() if Path({str(mode_file)!r}).exists() else "ok"
if mode == "turn_failed":
    print(json.dumps({{"type": "thread.started", "thread_id": "t-fail"}}))
    print(json.dumps({{"type": "turn.started"}}))
    print(json.dumps({{"type": "turn.failed", "error": {{"message": "mock turn failure"}}}}))
    sys.exit(1)
if mode == "malformed_json":
    print("not-valid-json")
    sys.exit(0)
if mode == "missing_turn_completed":
    print(json.dumps({{"type": "thread.started", "thread_id": "t-trunc"}}))
    print(json.dumps({{"type": "turn.started"}}))
    sys.exit(0)
if mode == "missing_thread_started":
    print(json.dumps({{"type": "turn.completed", "usage": {{"input_tokens": 1, "cached_input_tokens": 0, "output_tokens": 1, "reasoning_output_tokens": 0}}}}))
    sys.exit(0)
if mode == "nonzero":
    sys.stderr.write("mock fatal stderr\\n")
    sys.exit(2)
sys.exit(0)
""",
        encoding="utf-8",
    )
    fake.chmod(0o700)
    env = dict(PATH=str(work), HOME=str(work), CODEX_HOME=str(work))

    # Mismatched version reports version_match=False while global launch.exec stays available.
    gated = run_cli(["codex", "bindings"], env=env, cwd=work)
    assert gated.returncode == 0, gated.stderr
    gated_res = json.loads(gated.stdout)["result"]
    assert gated_res["version_match"] is False
    gated_exec = gated_res["interfaces"]["cli"]["launch.exec"]
    assert gated_exec["implemented"] is True
    assert gated_exec["available"] is True
    assert "verified" not in gated_exec

    # Invalid arguments must fail before spawning codex.
    bad_schema = work / "bad-schema.json"
    bad_schema.write_text("not json", encoding="utf-8")
    for bad in (
        ["cli", "exec"],
        ["cli", "exec", ""],
        ["cli", "exec", "   "],
        ["cli", "exec", "-"],
        ["cli", "exec", "--model", "", "hi"],
        ["cli", "exec", "--model", "-bad", "hi"],
        ["cli", "exec", "--model", "gpt 5", "hi"],
        ["cli", "exec", "--sandbox", "bogus", "hi"],
        ["cli", "exec", "--cd", str(work / "missing-dir"), "hi"],
        ["cli", "exec", "--output-schema", str(work / "missing-schema.json"), "hi"],
        ["cli", "exec", "--output-schema", str(bad_schema), "hi"],
        ["cli", "exec", "--unknown-flag", "hi"],
    ):
        failed = run_cli(["codex", *bad], env=env, cwd=work)
        assert failed.returncode != 0 and not failed.stdout, (bad, failed.returncode, failed.stderr)
    assert not calls.exists(), "invalid exec arguments must fail before spawning codex"

    # Fail-closed runtime error modes.
    for mode, expected_err in (
        ("turn_failed", "mock turn failure"),
        ("malformed_json", "invalid JSONL"),
        ("missing_turn_completed", "without turn.completed"),
        ("missing_thread_started", "missing thread.started"),
        ("nonzero", "mock fatal stderr"),
    ):
        mode_file.write_text(mode, encoding="utf-8")
        failed = run_cli(["codex", "--trace", "cli", "exec", "hello"], env=env, cwd=work)
        assert failed.returncode != 0, (mode, failed.stdout, failed.stderr)
        assert not failed.stdout, (mode, failed.stdout)
        assert expected_err in failed.stderr, (mode, failed.stderr)
        trace_records = [json.loads(l) for l in failed.stderr.splitlines() if l.startswith("{")]
        assert len(trace_records) == 1, (mode, failed.stderr)
        assert trace_records[0] == dict(
            harness="codex",
            namespace="cli", binding="launch.exec",
            implementation="cli",
            outcome="unknown",
        ), (mode, trace_records[0])

print("Codex exec typed prompt, structured JSON result, guards, and error handling passed.")
