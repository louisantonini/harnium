"""Scoped Codex exec verification: typed non-interactive prompt and structured JSON result."""

MEMBERS = [
    'launch.exec',
    'launch.exec.output_schema',
    'launch.exec.ephemeral',
    'launch.exec.skip_git_repo_check',
    'launch.exec.strict_config',
]

import json
from pathlib import Path
import subprocess
import sys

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


# Real Codex non-interactive exec against the isolated local fake Responses server.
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
    for member_id, param_name in (
        ("launch.exec.output_schema", "output-schema"),
        ("launch.exec.ephemeral", "ephemeral"),
        ("launch.exec.skip_git_repo_check", "skip-git-repo-check"),
        ("launch.exec.strict_config", "strict-config"),
    ):
        param_ref = caps_res["interfaces"]["cli"][member_id]
        assert param_ref["implemented"] is True, param_ref
        assert param_ref["available"] is True, param_ref
        assert param_ref["command"] == "cli exec", param_ref
        assert param_ref["parameter"] == param_name, param_ref
        assert param_ref["native_member"] == member_id, param_ref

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
    assert not any(
        (fx.codex_home / sub).exists() and any((fx.codex_home / sub).rglob("*"))
        for sub in ("sessions", "archived_sessions")
    )

    trace_lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
    assert dict(
        expected_meta,
        controls=[
            "launch.exec.ephemeral",
            "launch.exec.skip_git_repo_check",
            "launch.exec.strict_config",
        ],
    ) in trace_lines, trace_lines

    # Direct parameter behavioral contrasts against disposable loopback homes:
    # 1) Omitting --ephemeral persists a rollout file; --ephemeral above persisted none.
    persist_home = fx.root / "persist-codex"
    persist_home.mkdir()
    (persist_home / "config.toml").write_text((fx.codex_home / "config.toml").read_text(), encoding="utf-8")
    persist_env = dict(fx.env, CODEX_HOME=str(persist_home), CODEX_SQLITE_HOME=str(persist_home))
    fx.server.queue_text("persisted-ok")
    res_persist = run_cli(
        ["codex", "cli", "exec", "--skip-git-repo-check", "--strict-config", "persist-probe"],
        env=persist_env,
        cwd=fx.project,
    )
    assert res_persist.returncode == 0, (res_persist.returncode, res_persist.stderr)
    assert any((persist_home / "sessions").rglob("*.jsonl")), "expected rollout file without --ephemeral"

    # 2) Omitting --skip-git-repo-check in a non-git directory fails before hitting the server.
    reqs_before = len(fx.server.requests)
    res_no_git_skip = run_cli(
        ["codex", "cli", "exec", "--ephemeral", "--strict-config", "no-git-skip-probe"],
        env=fx.env,
        cwd=fx.project,
    )
    assert res_no_git_skip.returncode != 0
    assert "--skip-git-repo-check" in res_no_git_skip.stderr, res_no_git_skip.stderr
    assert len(fx.server.requests) == reqs_before

    # 3) --strict-config rejects unknown config.toml fields before hitting the server; omitting it succeeds.
    strict_home = fx.root / "strict-codex"
    strict_home.mkdir()
    (strict_home / "config.toml").write_text(
        (fx.codex_home / "config.toml").read_text() + '\nunknown_strict_test_key = "nope"\n',
        encoding="utf-8",
    )
    strict_env = dict(fx.env, CODEX_HOME=str(strict_home), CODEX_SQLITE_HOME=str(strict_home))
    res_strict_bad = run_cli(
        ["codex", "cli", "exec", "--ephemeral", "--skip-git-repo-check", "--strict-config", "strict-reject"],
        env=strict_env,
        cwd=fx.project,
    )
    assert res_strict_bad.returncode != 0
    assert "unknown_strict_test_key" in res_strict_bad.stderr, res_strict_bad.stderr
    assert len(fx.server.requests) == reqs_before

    fx.server.queue_text("non-strict-ok")
    res_non_strict = run_cli(
        ["codex", "cli", "exec", "--ephemeral", "--skip-git-repo-check", "non-strict-probe"],
        env=strict_env,
        cwd=fx.project,
    )
    assert res_non_strict.returncode == 0, (res_non_strict.returncode, res_non_strict.stderr)
    assert json.loads(res_non_strict.stdout)["result"]["text"] == "non-strict-ok"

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
            f"--trace={trace_file}",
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
    trace_lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
    assert dict(
        expected_meta,
        controls=[
            "launch.exec.output_schema",
            "launch.exec.ephemeral",
            "launch.exec.skip_git_repo_check",
            "launch.exec.strict_config",
        ],
    ) in trace_lines, trace_lines
    req2 = fx.server.requests[-1]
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
    assert any("resume" in text for text in fx.server.requests[-1].input_texts(role="user"))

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
    assert any("--version" in text for text in fx.server.requests[-1].input_texts(role="user"))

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
    assert multi_body["exit_code"] == 0
    assert multi_body["signal"] is None
    assert multi_body["error"] is None
    assert multi_body["usage"]["input_tokens"] == 14
    assert multi_body["usage"]["output_tokens"] == 5

    # Compare multi-message event chronology and field completeness against direct native codex exec --json oracle.
    fx.server.queue_response(
        [
            fx_mod.ev_response_created("resp_oracle_1"),
            fx_mod.ev_message_item_added("msg_oracle_1", ""),
            fx_mod.ev_output_text_delta("step one"),
            fx_mod.ev_assistant_message("step one", "msg_oracle_1"),
            fx_mod.ev_message_item_added("msg_oracle_2", ""),
            fx_mod.ev_output_text_delta("final step"),
            fx_mod.ev_assistant_message("final step", "msg_oracle_2"),
            fx_mod.ev_completed("resp_oracle_1", input_tokens=14, output_tokens=5),
        ]
    )
    native_ok = fx.exec("multi-message-probe", ephemeral=True, json_output=True)
    assert native_ok.returncode == 0, native_ok.stderr
    native_ok_events = [json.loads(line) for line in native_ok.stdout.splitlines() if line.strip()]
    assert [ev["type"] for ev in multi_body["events"]] == [ev["type"] for ev in native_ok_events], (
        multi_body["events"],
        native_ok_events,
    )
    assert [
        ev["item"]["text"]
        for ev in multi_body["events"]
        if ev.get("type") == "item.completed" and ev.get("item", {}).get("type") == "agent_message"
    ] == [
        ev["item"]["text"]
        for ev in native_ok_events
        if ev.get("type") == "item.completed" and ev.get("item", {}).get("type") == "agent_message"
    ]
    assert multi_body["usage"] == native_ok_events[-1]["usage"]

    # Real loopback SSE failure preserves complete native events & failure semantics with nonzero status.
    fail_events = [
        fx_mod.ev_response_created("resp_fail_1"),
        fx_mod.ev_message_item_added("msg_fail_1", ""),
        fx_mod.ev_output_text_delta("before failure"),
        fx_mod.ev_assistant_message("before failure", "msg_fail_1"),
        {
            "type": "response.failed",
            "response": {
                "id": "resp_fail_1",
                "status": "failed",
                "error": {"code": "rate_limit_exceeded", "message": "synthetic loopback rate limit"},
            },
        },
    ]
    fx.server.queue_response(fail_events)
    native_fail = fx.exec("loopback-fail-probe", ephemeral=True, json_output=True)
    assert native_fail.returncode != 0
    native_fail_events = [json.loads(line) for line in native_fail.stdout.splitlines() if line.strip()]
    assert any(ev.get("type") == "turn.failed" for ev in native_fail_events), native_fail_events

    fx.server.queue_response(fail_events)
    harn_fail = run_cli(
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
            "loopback-fail-probe",
        ],
        env=fx.env,
        cwd=fx.project,
    )
    assert harn_fail.returncode != 0, (harn_fail.returncode, harn_fail.stdout, harn_fail.stderr)
    assert "synthetic loopback rate limit" in harn_fail.stderr, harn_fail.stderr
    fail_doc = json.loads(harn_fail.stdout)
    assert fail_doc["meta"] == dict(
        harness="codex",
        namespace="cli",
        binding="launch.exec",
        implementation="cli",
        outcome="unknown",
    ), fail_doc["meta"]
    fail_body = fail_doc["result"]
    assert fail_body["status"] == "failed", fail_body
    assert fail_body["exit_code"] == native_fail.returncode, fail_body
    assert fail_body["signal"] is None, fail_body
    assert isinstance(fail_body["thread_id"], str) and fail_body["thread_id"], fail_body
    assert [m["text"] for m in fail_body["messages"]] == ["before failure"], fail_body["messages"]
    assert fail_body["text"] == "before failure", fail_body
    assert [ev["type"] for ev in fail_body["events"]] == [ev["type"] for ev in native_fail_events], (
        fail_body["events"],
        native_fail_events,
    )
    native_turn_failed = next(ev for ev in native_fail_events if ev.get("type") == "turn.failed")
    harn_turn_failed = next(ev for ev in fail_body["events"] if ev.get("type") == "turn.failed")
    assert harn_turn_failed == native_turn_failed
    assert fail_body["error"]["kind"] == "turn_failed", fail_body["error"]
    assert fail_body["error"]["native_error"] == native_turn_failed["error"], fail_body["error"]
    assert fail_body["error"]["stream_error"]["type"] == "error", fail_body["error"]
    assert "synthetic loopback rate limit" in fail_body["error"]["message"], fail_body["error"]

    trace_lines = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
    assert dict(expected_meta, outcome="unknown") in trace_lines, trace_lines
    assert not fx.server.unexpected_requests, fx.server.unexpected_requests
