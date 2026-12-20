"""Scoped Claude noninteractive cli.print and cli.print.stream verification."""

MEMBERS = ['cli.print', 'cli.print.stream']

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
        outer = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length)
                if not self.path.startswith("/v1/messages"):
                    outer.unexpected.append((self.path, raw.decode("utf-8", "replace")))
                    self.send_response(404)
                    self.end_headers()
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
                tool_names = [t.get("name") for t in body.get("tools", []) if isinstance(t, dict)]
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
                        usage=dict(output_tokens=max(1, len(outer.reply_chunks))),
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
        caps_proc = run_cli(["claude", "bindings"], env=env, cwd=home)
        assert caps_proc.returncode == 0, caps_proc.stderr
        caps = json.loads(caps_proc.stdout)["result"]
        assert caps["version_match"], caps["installed_version"]
        assert caps["commands"]["cli print"] == "cli.print"
        assert caps["commands"]["cli print stream"] == "cli.print.stream"

        print_ref = caps["interfaces"]["cli"]["cli.print"]
        assert print_ref["implemented"] is True
        assert print_ref["available"] is True
        assert print_ref["contract"]["effect"] == "submit"
        assert print_ref["contract"]["output"]["mode"] == "json"

        stream_ref = caps["interfaces"]["cli"]["cli.print.stream"]
        assert stream_ref["implemented"] is True
        assert stream_ref["available"] is True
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
            namespace="cli", binding="cli.print",
            implementation="cli",
            outcome="dispatched",
        ), parsed["meta"]
        body = parsed["result"]
        assert body["format"] == "json", body
        assert body["text"] == "local-print-ok", body
        assert body["is_error"] is False, body
        assert body["subtype"] == "success", body
        assert body["stop_reason"] == "end_turn", body
        assert isinstance(body["session_id"], str) and body["session_id"], body
        assert body["payload"]["type"] == "result", body["payload"]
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
        finally:
            srv.structured_payload = None
        assert res_schema.returncode == 0, (res_schema.returncode, res_schema.stderr, res_schema.stdout)
        schema_body = json.loads(res_schema.stdout)["result"]
        assert schema_body["session_id"] == explicit_sid, schema_body
        assert schema_body["structured_output"] == {"answer": "42"}, schema_body
        assert any(p.name == f"{explicit_sid}.jsonl" for p in proj_dir.rglob("*.jsonl")), (
            "expected explicit --session-id print turn to persist transcript"
        )

        # 5. cli.print.stream with partial messages, hook events flag, and NDJSON streaming.
        srv.reply_chunks = ["delta-one-", "delta-two"]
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
                probe_stream,
            ],
            env=env,
            cwd=home,
        )
        assert res_stream.returncode == 0, (res_stream.returncode, res_stream.stderr, res_stream.stdout)
        lines = [json.loads(line) for line in res_stream.stdout.splitlines() if line.strip()]
        assert lines, "expected NDJSON events from print stream"
        for rec in lines:
            assert rec["meta"] == dict(
                harness="claude",
                namespace="cli", binding="cli.print.stream",
                implementation="cli",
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
        assert not srv.unexpected, srv.unexpected

        # Verify trace receipts recorded both cli.print and cli.print.stream.
        trace_entries = [json.loads(line) for line in trace_file.read_text().splitlines() if line.strip()]
        assert dict(
            harness="claude",
            namespace="cli", binding="cli.print",
            controls=["cli.print.model", "cli.print.effort"],
            implementation="cli",
            outcome="dispatched",
        ) in trace_entries, trace_entries
        assert dict(
            harness="claude",
            namespace="cli", binding="cli.print.stream",
            controls=["cli.print.stream.effort"],
            implementation="cli",
            outcome="streamed",
        ) in trace_entries, trace_entries


def verify_mock_guards():
    with tempfile.TemporaryDirectory(prefix="harnctl-claude-print-mock-") as tmp:
        work = Path(tmp).resolve()
        calls = work / "calls.jsonl"
        mode_file = work / "mode.txt"
        fake = work / "claude"
        fake.write_text(
            f"""#!{sys.executable}
import json, sys
from pathlib import Path
if sys.argv[1:] == ["--version"]:
    print("2.1.331 (Claude Code)")
    sys.exit(0)
with open({str(calls)!r}, "a") as fh:
    fh.write(json.dumps(sys.argv[1:]) + "\\n")
mode = Path({str(mode_file)!r}).read_text().strip() if Path({str(mode_file)!r}).exists() else "ok"
if mode == "bad_json":
    print("not-json")
    sys.exit(0)
if mode == "result_error":
    print(json.dumps({{"type": "result", "subtype": "error", "is_error": True, "result": "budget cap hit", "session_id": "s1"}}))
    sys.exit(0)
if mode == "nonzero":
    sys.stderr.write("mock claude fatal\\n")
    sys.exit(2)
if mode == "stream_bad_jsonl":
    print(json.dumps({{"type": "system", "subtype": "init", "session_id": "s1"}}))
    print("broken-json")
    sys.exit(0)
if mode == "stream_truncated":
    print(json.dumps({{"type": "system", "subtype": "init", "session_id": "s1"}}))
    sys.exit(0)
if mode == "stream_error_result":
    print(json.dumps({{"type": "system", "subtype": "init", "session_id": "s1"}}))
    print(json.dumps({{"type": "result", "subtype": "error", "is_error": True, "result": "stream err", "session_id": "s1"}}))
    sys.exit(0)
sys.exit(0)
""",
            encoding="utf-8",
        )
        fake.chmod(0o700)
        env = dict(PATH=str(work), HOME=str(work), CLAUDE_CONFIG_DIR=str(work))

        # Version gating: mismatched revision must report version_match=False.
        caps_res = run_cli(["claude", "bindings"], env=env, cwd=work)
        assert caps_res.returncode == 0, caps_res.stderr
        caps_doc = json.loads(caps_res.stdout)["result"]
        assert caps_doc["version_match"] is False
        refs = caps_doc["interfaces"]["cli"]
        assert refs["cli.print"]["implemented"] is True and "verified" not in refs["cli.print"]
        assert refs["cli.print.stream"]["implemented"] is True and "verified" not in refs["cli.print.stream"]

        # Pre-spawn validation guards must reject bad inputs without spawning claude.
        for bad in (
            ["print"],
            ["cli", "print"],
            ["cli", "print", ""],
            ["cli", "print", "   "],
            ["cli", "print", "--output-format", "stream-json", "hi"],
            ["cli", "print", "--model", "-bad", "hi"],
            ["cli", "print", "--effort", "ultra", "hi"],
            ["cli", "print", "--system-prompt", "a", "--append-system-prompt", "b", "hi"],
            ["cli", "print", "--json-schema", "not-json", "hi"],
            ["cli", "print", "--max-budget-usd", "0", "hi"],
            ["cli", "print", "--resume", "not-a-uuid", "hi"],
            ["cli", "print", "--setting-sources", "managed", "hi"],
            ["cli", "print", "stream"],
            ["cli", "print", "stream", "   "],
            ["cli", "print", "stream", "--output-format", "json", "hi"],
        ):
            failed = run_cli(["claude", *bad], env=env, cwd=work)
            assert failed.returncode != 0 and not failed.stdout, (bad, failed.returncode, failed.stderr)
        assert not calls.exists(), "invalid print/stream args must fail before spawning claude"

        # Fail-closed runtime error modes for cli.print.
        for mode, expected_err in (
            ("bad_json", "invalid JSON"),
            ("result_error", "budget cap hit"),
            ("nonzero", "mock claude fatal"),
        ):
            mode_file.write_text(mode, encoding="utf-8")
            failed = run_cli(["claude", "--trace", "cli", "print", "hello"], env=env, cwd=work)
            assert failed.returncode != 0 and not failed.stdout, (mode, failed.stdout, failed.stderr)
            assert expected_err in failed.stderr, (mode, failed.stderr)
            traces = [json.loads(l) for l in failed.stderr.splitlines() if l.startswith("{")]
            assert traces == [
                dict(harness="claude", namespace="cli", binding="cli.print", implementation="cli", outcome="unknown")
            ], (mode, traces)

        # Fail-closed runtime error modes for cli.print.stream.
        for mode, expected_err in (
            ("stream_bad_jsonl", "invalid JSONL"),
            ("stream_truncated", "without a terminal result event"),
            ("stream_error_result", "stream err"),
            ("nonzero", "mock claude fatal"),
        ):
            mode_file.write_text(mode, encoding="utf-8")
            failed = run_cli(["claude", "--trace", "cli", "print", "stream", "hello"], env=env, cwd=work)
            assert failed.returncode != 0, (mode, failed.stdout, failed.stderr)
            assert expected_err in failed.stderr, (mode, failed.stderr)
            traces = [json.loads(l) for l in failed.stderr.splitlines() if l.startswith("{")]
            assert traces == [
                dict(harness="claude", namespace="cli", binding="cli.print.stream", implementation="cli", outcome="unknown")
            ], (mode, traces)


if __name__ == "__main__":
    verify_real_claude()
    verify_mock_guards()
    print("Claude cli.print and cli.print.stream verification, guards, and fail-closed checks passed.")
