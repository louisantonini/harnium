"""Scoped Claude noninteractive cli.print and cli.print.stream verification."""
from verification.contracts import contracts

MEMBERS = [
    "print.stream.system-prompt",
    "print.stream.append-system-prompt",
    "print.stream.tools",
    "print.stream.disallowed-tools",
    "print.stream.session-id",
    "print.stream.setting-sources",
    "print.stream.json-schema",
    "print.stream.max-budget-usd",
    "print.stream.no-session-persistence",
    "print.stream.permission-prompts",
    "print.system-prompt",
    "print.append-system-prompt",
    "print.tools",
    "print.disallowed-tools",
    "print.session-id",
    "print.setting-sources",
    "print",
    "print.output-format",
    "print.json-schema",
    "print.max-budget-usd",
    "print.no-session-persistence",
    "permission-prompts",
    "print.stream",
    "print.include-partial-messages",
    "print.include-hook-events",
    "print.forward-subagent-text",
]

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading

sys.dont_write_bytecode = True

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None


class FakeMessagesServer:
    """Isolated local Messages SSE provider for disposable print verification."""

    def __init__(self):
        self.requests = []
        self.unexpected = []
        self.reply_chunks = ["local-print-", "ok"]
        self.structured_payload = None
        self.output_tokens = None
        self.http_error = None
        outer = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length)
                path = self.path.split("?")[0]
                if path == "/v1/messages/count_tokens":
                    resp = json.dumps({"input_tokens": 10}).encode()
                    self.send_response(200)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(resp)))
                    self.end_headers()
                    self.wfile.write(resp)
                    return
                if not path.startswith("/v1/messages"):
                    outer.unexpected.append((self.path, raw.decode("utf-8", "replace")))
                    self.send_response(404)
                    self.end_headers()
                    return
                if outer.http_error is not None:
                    code, err_body = outer.http_error
                    raw_err = json.dumps(err_body).encode()
                    self.send_response(code)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(raw_err)))
                    self.end_headers()
                    self.wfile.write(raw_err)
                    return
                body = json.loads(raw)
                outer.requests.append(dict(path=self.path, headers=dict(self.headers), body=body))
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()

                def emit(kind, **fields):
                    payload = json.dumps(dict(type=kind, **fields))
                    self.wfile.write(f"event: {kind}\ndata: {payload}\n\n".encode())
                    self.wfile.flush()

                emit(
                    "message_start",
                    message=dict(
                        id=f"msg_local_{len(outer.requests)}",
                        type="message",
                        role="assistant",
                        model=body.get("model", "claude-test"),
                        content=[],
                        usage=dict(input_tokens=11, output_tokens=0),
                    ),
                )
                messages = body.get("messages", [])
                msg_blob = json.dumps(messages)
                has_tool_result = "tool_result" in msg_blob
                tool_names = [t.get("name") for t in body.get("tools", []) if isinstance(t, dict)]
                write_target = None
                if not has_tool_result and "HARNCTL_WRITE_PROMPT:" in msg_blob:
                    for msg in messages:
                        content = msg.get("content")
                        text = content if isinstance(content, str) else json.dumps(content)
                        if "HARNCTL_WRITE_PROMPT:" in text:
                            write_target = text.split("HARNCTL_WRITE_PROMPT:", 1)[1].strip().split()[0].strip('"')
                            break

                if outer.structured_payload is not None and "StructuredOutput" in tool_names:
                    emit(
                        "content_block_start",
                        index=0,
                        content_block=dict(
                            type="tool_use",
                            id="toolu_structured_1",
                            name="StructuredOutput",
                            input={},
                        ),
                    )
                    emit(
                        "content_block_delta",
                        index=0,
                        delta=dict(
                            type="input_json_delta",
                            partial_json=json.dumps(outer.structured_payload),
                        ),
                    )
                    emit("content_block_stop", index=0)
                    emit(
                        "message_delta",
                        delta=dict(stop_reason="tool_use", stop_sequence=None),
                        usage=dict(output_tokens=4),
                    )
                elif write_target is not None:
                    emit(
                        "content_block_start",
                        index=0,
                        content_block=dict(type="tool_use", id="toolu_write_1", name="Write", input={}),
                    )
                    emit(
                        "content_block_delta",
                        index=0,
                        delta=dict(
                            type="input_json_delta",
                            partial_json=json.dumps({"file_path": write_target, "content": "should-not-write\n"}),
                        ),
                    )
                    emit("content_block_stop", index=0)
                    emit(
                        "message_delta",
                        delta=dict(stop_reason="tool_use", stop_sequence=None),
                        usage=dict(output_tokens=4),
                    )
                elif not has_tool_result and "HARNCTL_SUBAGENT_PROBE" in msg_blob:
                    emit(
                        "content_block_start",
                        index=0,
                        content_block=dict(type="tool_use", id="toolu_agent_1", name="Agent", input={}),
                    )
                    emit(
                        "content_block_delta",
                        index=0,
                        delta=dict(
                            type="input_json_delta",
                            partial_json=json.dumps({
                                "description": "subagent probe",
                                "prompt": "HARNCTL_SUBAGENT_CHILD",
                                "subagent_type": "general-purpose",
                            }),
                        ),
                    )
                    emit("content_block_stop", index=0)
                    emit(
                        "message_delta",
                        delta=dict(stop_reason="tool_use", stop_sequence=None),
                        usage=dict(output_tokens=4),
                    )
                elif not has_tool_result and "HARNCTL_SUBAGENT_CHILD" in msg_blob:
                    emit("content_block_start", index=0, content_block=dict(type="text", text=""))
                    emit(
                        "content_block_delta",
                        index=0,
                        delta=dict(type="text_delta", text="subagent-forwarded-ok"),
                    )
                    emit("content_block_stop", index=0)
                    emit(
                        "message_delta",
                        delta=dict(stop_reason="end_turn", stop_sequence=None),
                        usage=dict(output_tokens=3),
                    )
                else:
                    emit("content_block_start", index=0, content_block=dict(type="text", text=""))
                    for chunk in outer.reply_chunks:
                        emit(
                            "content_block_delta",
                            index=0,
                            delta=dict(type="text_delta", text=chunk),
                        )
                    emit("content_block_stop", index=0)
                    emit(
                        "message_delta",
                        delta=dict(stop_reason="end_turn", stop_sequence=None),
                        usage=dict(
                            output_tokens=outer.output_tokens
                            if outer.output_tokens is not None
                            else max(1, len(outer.reply_chunks))
                        ),
                    )
                emit("message_stop")

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    @property
    def port(self):
        return self.server.server_port

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        self.server.shutdown()
        self.server.server_close()


def run_cli(args, *, env, cwd, timeout=30):
    return subprocess.run(
        [str(binary), *args],
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=timeout,
    )


def verify_real_claude():
    with tempfile.TemporaryDirectory(prefix="harnctl-claude-print-") as tmp, FakeMessagesServer() as srv:
        home = Path(tmp).resolve()
        config = home / ".claude"
        config.mkdir()
        trace_file = trace_arg if trace_arg is not None else home / "trace.jsonl"
        if not trace_file.exists():
            trace_file.touch(mode=0o600)

        env = dict(
            PATH=os.environ["PATH"],
            HOME=str(home),
            TMPDIR=str(home),
            CLAUDE_CONFIG_DIR=str(config),
            ANTHROPIC_AUTH_TOKEN="local-test-token",
            ANTHROPIC_BASE_URL=f"http://127.0.0.1:{srv.port}",
            DISABLE_AUTOUPDATER="1",
            CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
        )

        # 1. Capabilities and help discovery checks.
        caps = contracts("claude")
        assert caps["commands"]["cli print"] == "print"
        assert caps["commands"]["cli print stream"] == "print.stream"

        print_ref = caps["interfaces"]["cli"]["print"]
        assert print_ref["contract"]["effect"] == "submit"
        assert print_ref["contract"]["output"]["mode"] == "json"

        stream_ref = caps["interfaces"]["cli"]["print.stream"]
        assert stream_ref["contract"]["effect"] == "submit"
        assert stream_ref["contract"]["output"]["mode"] == "ndjson"

        help_print = run_cli(["claude", "--trace", "cli", "print", "--help"], env=env, cwd=home)
        assert help_print.returncode == 0 and not help_print.stderr, help_print.stderr
        for token in ("--output-format", "--json-schema", "--max-budget-usd", "--no-session-persistence", "<PROMPT>"):
            assert token in help_print.stdout, (token, help_print.stdout)

        help_stream = run_cli(["claude", "--trace", "cli", "print", "stream", "--help"], env=env, cwd=home)
        assert help_stream.returncode == 0 and not help_stream.stderr, help_stream.stderr
        for token in ("--include-partial-messages", "--include-hook-events", "--forward-subagent-text", "<PROMPT>"):
            assert token in help_stream.stdout, (token, help_stream.stdout)

        # 2. Default cli.print (json output format) with composable prompt controls & no-session-persistence.
        probe_json = "harnctl-claude-print-json-probe"
        res_json = run_cli(
            [
                "claude",
                f"--trace={trace_file}",
                "cli",
                "print",
                "--output-format",
                "json",
                "--model",
                "claude-sonnet-4-6",
                "--effort",
                "low",
                "--append-system-prompt",
                "append-marker-alpha",
                "--tools",
                "Read",
                "--disallowed-tools",
                "Bash(rm *)",
                "--max-budget-usd",
                "0.50",
                "--no-session-persistence",
                "--setting-sources",
                "",
                "--permission-prompts",
                "none",
                probe_json,
            ],
            env=env,
            cwd=home,
        )
        assert res_json.returncode == 0, (res_json.returncode, res_json.stderr, res_json.stdout)
        parsed = json.loads(res_json.stdout)
        assert parsed["meta"] == dict(
            harness="claude",
            namespace="cli", binding="print",

            outcome="dispatched",
        ), parsed["meta"]
        body = parsed["result"]
        assert body["format"] == "json", body
        assert body["text"] == "local-print-ok", body
        assert body["is_error"] is False, body
        assert body["exit_code"] == 0, body
        assert body["stderr"] is None, body
        assert body["errors"] is None, body
        assert body["subtype"] == "success", body
        assert body["stop_reason"] == "end_turn", body
        assert isinstance(body["session_id"], str) and body["session_id"], body
        assert body["payload"]["type"] == "result", body["payload"]
        assert json.loads(body["raw"]) == body["payload"], body
        assert body["usage"]["input_tokens"] == 11, body["usage"]

        req1 = srv.requests[-1]["body"]
        assert req1["model"] == "claude-sonnet-4-6", req1["model"]
        assert req1.get("output_config", {}).get("effort") == "low", req1.get("output_config")
        assert "append-marker-alpha" in json.dumps(req1.get("system", "")), req1.get("system")
        assert probe_json in json.dumps(req1.get("messages", [])), req1.get("messages")
        proj_dir = config / "projects"
        assert not (proj_dir.exists() and list(proj_dir.rglob("*.jsonl"))), (
            "expected --no-session-persistence to skip transcript files"
        )

        # 3. cli.print with --output-format text and flag-like prompt after `--`.
        srv.reply_chunks = ["plain-text-reply"]
        res_text = run_cli(
            [
                "claude",
                f"--trace={trace_file}",
                "cli",
                "print",
                "--output-format",
                "text",
                "--system-prompt",
                "replace-system-marker-beta",
                "--no-session-persistence",
                "--",
                "--version",
            ],
            env=env,
            cwd=home,
        )
        assert res_text.returncode == 0, (res_text.returncode, res_text.stderr, res_text.stdout)
        text_body = json.loads(res_text.stdout)["result"]
        assert text_body["format"] == "text", text_body
        assert text_body["text"] == "plain-text-reply", text_body
        assert text_body["exit_code"] == 0, text_body
        assert text_body["payload"] is None, text_body
        req2 = srv.requests[-1]["body"]
        assert "replace-system-marker-beta" in json.dumps(req2.get("system", "")), req2.get("system")
        assert "--version" in json.dumps(req2.get("messages", [])), req2.get("messages")

        # 4. cli.print with --json-schema structured output & explicit --session-id persistence.
        schema = json.dumps(
            {
                "type": "object",
                "properties": {"answer": {"type": "string"}},
                "required": ["answer"],
            }
        )
        explicit_sid = "11111111-2222-4333-8444-555555555555"
        srv.structured_payload = {"answer": "42"}
        try:
            res_schema = run_cli(
                [
                    "claude",
                    f"--trace={trace_file}",
                    "cli",
                    "print",
                    "--json-schema",
                    schema,
                    "--session-id",
                    explicit_sid,
                    "return structured answer",
                ],
                env=env,
                cwd=home,
            )
            stream_sid = "22222222-2222-4333-8444-555555555555"
            structured = run_cli(
                ["claude", f"--trace={trace_file}", "cli", "print", "stream",
                 "--system-prompt", "stream-system-marker", "--session-id", stream_sid,
                 "--json-schema", schema, "return structured answer"],
                env=env, cwd=home,
            )
            assert structured.returncode == 0, structured.stderr
            result = json.loads(structured.stdout.splitlines()[-1])["result"]["event"]
            assert result["session_id"] == stream_sid and result["structured_output"] == {"answer": "42"}, result
            assert "stream-system-marker" in json.dumps(srv.requests[-1]["body"]["system"])
        finally:
            srv.structured_payload = None
        assert res_schema.returncode == 0, (res_schema.returncode, res_schema.stderr, res_schema.stdout)
        schema_body = json.loads(res_schema.stdout)["result"]
        assert schema_body["session_id"] == explicit_sid, schema_body
        assert schema_body["structured_output"] == {"answer": "42"}, schema_body
        assert any(p.name == f"{explicit_sid}.jsonl" for p in proj_dir.rglob("*.jsonl")), (
            "expected explicit --session-id print turn to persist transcript"
        )

        # 4b. cli.permission-prompts=none denies prompting tool writes cleanly under default permission-mode.
        denied_target = home / "denied_prompt_write.txt"
        res_pp = run_cli(
            [
                "claude",
                "cli",
                "print",
                "--permission-mode",
                "default",
                "--permission-prompts",
                "none",
                "--no-session-persistence",
                f"HARNCTL_WRITE_PROMPT:{denied_target}",
            ],
            env=env,
            cwd=home,
        )
        assert res_pp.returncode == 0, (res_pp.returncode, res_pp.stderr, res_pp.stdout)
        pp_body = json.loads(res_pp.stdout)["result"]
        assert pp_body["is_error"] is False and not denied_target.exists(), pp_body
        assert any(d.get("tool_name") == "Write" for d in pp_body["payload"].get("permission_denials", [])), pp_body

        # 5. cli.print.stream baseline vs partial messages, hook events flag, subagent text, and NDJSON streaming.
        srv.reply_chunks = ["delta-one-", "delta-two"]
        base_stream = run_cli(
            [
                "claude",
                "cli",
                "print",
                "stream",
                "--no-session-persistence",
                "stream-baseline",
            ],
            env=env,
            cwd=home,
        )
        assert base_stream.returncode == 0, (base_stream.returncode, base_stream.stderr)
        base_types = [json.loads(line)["result"]["type"] for line in base_stream.stdout.splitlines() if line.strip()]
        assert "stream_event" not in base_types, base_types

        probe_stream = "harnctl-claude-print-stream-probe"
        res_stream = run_cli(
            [
                "claude",
                f"--trace={trace_file}",
                "cli",
                "print",
                "stream",
                "--include-partial-messages",
                "--include-hook-events",
                "--forward-subagent-text",
                "--effort",
                "low",
                "--no-session-persistence",
                "--append-system-prompt", "stream-append-marker",
                "--tools", "Read",
                "--disallowed-tools", "Bash",
                "--setting-sources", "",
                "--permission-prompts", "none",
                "--max-budget-usd", "0.50",
                probe_stream,
            ],
            env=env,
            cwd=home,
        )
        assert res_stream.returncode == 0, (res_stream.returncode, res_stream.stderr, res_stream.stdout)
        lines = [json.loads(line) for line in res_stream.stdout.splitlines() if line.strip()]
        assert "stream-append-marker" in json.dumps(srv.requests[-1]["body"]["system"])
        assert lines, "expected NDJSON events from print stream"
        for rec in lines:
            assert rec["meta"] == dict(
                harness="claude",
                namespace="cli", binding="print.stream",

                outcome="observed",
            ), rec["meta"]
            assert isinstance(rec["result"]["type"], str) and rec["result"]["type"], rec["result"]

        types = [rec["result"]["type"] for rec in lines]
        assert "system" in types, types
        assert "stream_event" in types, types
        assert "assistant" in types, types
        assert types[-1] == "result", types
        text_deltas = [
            rec["result"]["event"]["event"]["delta"]["text"]
            for rec in lines
            if rec["result"]["type"] == "stream_event"
            and rec["result"]["event"].get("event", {}).get("type") == "content_block_delta"
            and rec["result"]["event"]["event"].get("delta", {}).get("type") == "text_delta"
        ]
        assert text_deltas == ["delta-one-", "delta-two"], text_deltas
        final_event = lines[-1]["result"]["event"]
        assert final_event["is_error"] is False and final_event["result"] == "delta-one-delta-two", final_event

        req_stream = srv.requests[-1]["body"]
        assert probe_stream in json.dumps(req_stream.get("messages", [])), req_stream.get("messages")

        # 5b. cli.print.include-hook-events emits non-SessionStart hook_started/hook_response only when requested.
        hook_proj = home / "hook_proj"
        (hook_proj / ".claude").mkdir(parents=True)
        hook_script = hook_proj / "emit_hook.py"
        hook_script.write_text(
            "import json, sys\nevent = json.load(sys.stdin)\n"
            "print(json.dumps({'hookSpecificOutput': {'hookEventName': event['hook_event_name'], 'additionalContext': 'hook-ok'}}))\n",
            encoding="utf-8",
        )
        (hook_proj / ".claude" / "settings.json").write_text(
            json.dumps({"hooks": {"UserPromptSubmit": [{"hooks": [{"type": "command", "command": f"python3 {hook_script}"}]}]}}),
            encoding="utf-8",
        )
        hook_off = run_cli(
            ["claude", "cli", "print", "stream", "--no-session-persistence", "hook-off"],
            env=env,
            cwd=hook_proj,
        )
        assert hook_off.returncode == 0, hook_off.stderr
        hook_off_events = [
            json.loads(l)["result"]["event"]
            for l in hook_off.stdout.splitlines()
            if l.strip() and json.loads(l)["result"].get("subtype") in ("hook_started", "hook_response")
        ]
        assert not any(ev.get("hook_event") == "UserPromptSubmit" for ev in hook_off_events), hook_off_events

        hook_on = run_cli(
            [
                "claude",
                f"--trace={trace_file}",
                "cli",
                "print",
                "stream",
                "--include-hook-events",
                "--no-session-persistence",
                "hook-on",
            ],
            env=env,
            cwd=hook_proj,
        )
        assert hook_on.returncode == 0, hook_on.stderr
        hook_on_pairs = {
            (ev.get("subtype"), ev.get("hook_event"))
            for ev in (json.loads(l)["result"]["event"] for l in hook_on.stdout.splitlines() if l.strip())
            if ev.get("type") == "system"
        }
        assert ("hook_started", "UserPromptSubmit") in hook_on_pairs and (
            "hook_response",
            "UserPromptSubmit",
        ) in hook_on_pairs, hook_on_pairs

        # 5c. cli.print.forward-subagent-text forwards subagent assistant text with parent_tool_use_id.
        sub_stream = run_cli(
            [
                "claude",
                f"--trace={trace_file}",
                "cli",
                "print",
                "stream",
                "--forward-subagent-text",
                "--no-session-persistence",
                "HARNCTL_SUBAGENT_PROBE",
            ],
            env=env,
            cwd=home,
        )
        assert sub_stream.returncode == 0, (sub_stream.returncode, sub_stream.stderr, sub_stream.stdout)
        sub_events = [json.loads(l)["result"]["event"] for l in sub_stream.stdout.splitlines() if l.strip()]
        assert any(
            ev.get("type") == "assistant"
            and ev.get("parent_tool_use_id") == "toolu_agent_1"
            and "subagent-forwarded-ok" in json.dumps(ev.get("message", {}))
            for ev in sub_events
        ), sub_events

        # 6. Native error-result parity: budget exhaustion & structured-output retry exhaustion & API 400.
        # 6a. Budget exhaustion (is_error=true, exit_code=1, errors[] without result string).
        srv.reply_chunks = ["budget-probe-reply"]
        srv.output_tokens = 100000
        try:
            native_budget = subprocess.run(
                ["claude", "-p", "--output-format", "json", "--max-budget-usd", "0.00001", "--no-session-persistence", "budget"],
                cwd=home, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=20,
            )
            assert native_budget.returncode == 1, native_budget
            native_budget_json = json.loads(native_budget.stdout)

            hc_budget = run_cli(
                ["claude", "cli", "print", "--max-budget-usd", "0.00001", "--no-session-persistence", "budget"],
                env=env, cwd=home,
            )
            assert hc_budget.returncode == 0, (hc_budget.returncode, hc_budget.stderr, hc_budget.stdout)
            b_res = json.loads(hc_budget.stdout)["result"]
            assert b_res["is_error"] is True and b_res["exit_code"] == native_budget.returncode, b_res
            assert b_res["subtype"] == native_budget_json["subtype"] == "error_max_budget_usd", b_res
            assert b_res["stop_reason"] == native_budget_json["stop_reason"], b_res
            assert b_res["errors"] == native_budget_json["errors"], b_res
            assert b_res["text"] is None, b_res
            assert isinstance(b_res["session_id"], str) and b_res["session_id"], b_res
            assert b_res["usage"] == native_budget_json["usage"], b_res
            assert json.loads(b_res["raw"]) == b_res["payload"], b_res
            assert b_res["payload"]["modelUsage"] == native_budget_json["modelUsage"], b_res

            # Same budget exhaustion in cli.print.stream must emit every event including terminal result in native order.
            native_b_stream = subprocess.run(
                ["claude", "-p", "--output-format", "stream-json", "--verbose", "--max-budget-usd", "0.00001", "--no-session-persistence", "budget"],
                cwd=home, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=20,
            )
            assert native_b_stream.returncode == 1, native_b_stream
            native_b_events = [json.loads(l) for l in native_b_stream.stdout.splitlines() if l.strip()]

            hc_b_stream = run_cli(
                ["claude", "cli", "print", "stream", "--max-budget-usd", "0.00001", "--no-session-persistence", "budget"],
                env=env, cwd=home,
            )
            assert hc_b_stream.returncode != 0, (hc_b_stream.returncode, hc_b_stream.stdout, hc_b_stream.stderr)
            assert "maximum budget" in hc_b_stream.stderr.lower(), hc_b_stream.stderr
            hc_b_events = [json.loads(l)["result"] for l in hc_b_stream.stdout.splitlines() if l.strip()]
            assert [e["type"] for e in hc_b_events] == [e["type"] for e in native_b_events], (hc_b_events, native_b_events)
            assert hc_b_events[-1]["type"] == "result", hc_b_events[-1]
            assert hc_b_events[-1]["event"]["is_error"] is True, hc_b_events[-1]
            assert hc_b_events[-1]["event"]["subtype"] == "error_max_budget_usd", hc_b_events[-1]
            assert hc_b_events[-1]["event"]["errors"] == native_b_events[-1]["errors"], hc_b_events[-1]
            assert hc_b_events[-1]["event"]["usage"] == native_b_events[-1]["usage"], hc_b_events[-1]
        finally:
            srv.output_tokens = None

        # 6b. Structured output retry exhaustion (multiplicity + error_max_structured_output_retries).
        strict_schema = json.dumps({"type": "object", "properties": {"count": {"type": "number"}}, "required": ["count"]})
        srv.structured_payload = {"count": "not-a-number"}
        try:
            native_so_err = subprocess.run(
                ["claude", "-p", "--output-format", "stream-json", "--verbose", "--json-schema", strict_schema, "--no-session-persistence", "fail structured"],
                cwd=home, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=20,
            )
            assert native_so_err.returncode == 1, native_so_err
            native_so_events = [json.loads(l) for l in native_so_err.stdout.splitlines() if l.strip()]

            hc_so_json = run_cli(
                ["claude", "cli", "print", "--json-schema", strict_schema, "--no-session-persistence", "fail structured"],
                env=env, cwd=home,
            )
            assert hc_so_json.returncode == 0, hc_so_json.stderr
            so_res = json.loads(hc_so_json.stdout)["result"]
            assert so_res["is_error"] is True and so_res["exit_code"] == 1, so_res
            assert so_res["subtype"] == "error_max_structured_output_retries", so_res
            assert so_res["payload"]["num_turns"] == native_so_events[-1]["num_turns"], so_res
            assert so_res["errors"], so_res

            hc_so_stream = run_cli(
                ["claude", "cli", "print", "stream", "--json-schema", strict_schema, "--no-session-persistence", "fail structured"],
                env=env, cwd=home,
            )
            assert hc_so_stream.returncode != 0, hc_so_stream.stdout
            hc_so_events = [json.loads(l)["result"] for l in hc_so_stream.stdout.splitlines() if l.strip()]
            assert [e["type"] for e in hc_so_events] == [e["type"] for e in native_so_events], (
                [e["type"] for e in hc_so_events],
                [e["type"] for e in native_so_events],
            )
            assert hc_so_events[-1]["type"] == "result" and hc_so_events[-1]["event"]["is_error"] is True
            assert hc_so_events[-1]["event"]["subtype"] == "error_max_structured_output_retries"
        finally:
            srv.structured_payload = None

        # 6c. API 400 error preserves result text, api_error_status, session_id, exit_code.
        srv.http_error = (400, {"type": "error", "error": {"type": "invalid_request_error", "message": "bad-request-400"}})
        try:
            hc_400 = run_cli(
                ["claude", "cli", "print", "--no-session-persistence", "api-400"],
                env=env, cwd=home,
            )
            assert hc_400.returncode == 0, hc_400.stderr
            r400 = json.loads(hc_400.stdout)["result"]
            assert r400["is_error"] is True and r400["exit_code"] == 1, r400
            assert "bad-request-400" in (r400["text"] or ""), r400
            assert r400["payload"]["api_error_status"] == 400, r400
        finally:
            srv.http_error = None

        # 6d. Negative invalid input fails closed without hitting server.
        req_count_before = len(srv.requests)
        for bad_args in (
            ["claude", "cli", "print", "--json-schema", "[]", "bad"],
            ["claude", "cli", "print", "--permission-prompts", "auto", "bad"],
        ):
            bad_res = run_cli(bad_args, env=env, cwd=home)
            assert bad_res.returncode != 0 and not bad_res.stdout, (bad_args, bad_res)
        assert len(srv.requests) == req_count_before

        assert not srv.unexpected, srv.unexpected

        # Verify trace receipts recorded cli.print, cli.print.stream, and their parameter bindings.
        trace_entries = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
        assert dict(
            harness="claude",
            namespace="cli", binding="print",
            controls=[
                "print.model",
                "print.effort",
                "print.output-format",
                "print.max-budget-usd",
                "print.no-session-persistence",
                "permission-prompts",
                "print.append-system-prompt",
                "print.tools",
                "print.disallowed-tools",
                "print.setting-sources",
            ],

            outcome="dispatched",
        ) in trace_entries, trace_entries
        assert dict(
            harness="claude",
            namespace="cli", binding="print",
            controls=["print.json-schema", "print.session-id"],

            outcome="dispatched",
        ) in trace_entries, trace_entries
        assert dict(
            harness="claude",
            namespace="cli", binding="print.stream",
            controls=[
                "print.stream.effort",
                "print.include-partial-messages",
                "print.include-hook-events",
                "print.forward-subagent-text",
                "print.stream.append-system-prompt",
                "print.stream.tools",
                "print.stream.disallowed-tools",
                "print.stream.setting-sources",
                "print.stream.max-budget-usd",
                "print.stream.no-session-persistence",
                "print.stream.permission-prompts",
            ],

            outcome="streamed",
        ) in trace_entries, trace_entries


if __name__ == "__main__":
    verify_real_claude()
