"""Verify scoped writes for Claude streamed print controls and budget failure."""

MEMBERS = [
    "print.stream.append-system-prompt",
    "print.stream.disallowed-tools",
    "print.stream.json-schema",
    "print.stream.max-budget-usd",
    "print.stream.no-session-persistence",
    "print.stream.permission-prompts",
    "print.stream.session-id",
    "print.stream.setting-sources",
    "print.stream.system-prompt",
    "print.stream.tools",
]

import json
from pathlib import Path
import signal
import tempfile
import uuid

from verification.cleanup.claude.cli.print_controls import (
    TRACE_ARG,
    WRITE_TAG,
    GatedControlsServer,
    assert_clean_residue,
    harnctl_cmd,
    normalize_delta,
    parse_stream_ndjson,
)
from verification.fixtures.claude.native_write_fixture import (
    build_env,
    install_deadline,
    make_layout,
    run_bounded,
)
from verification.fixtures.filesystem_fixture import snapshot


def check_stream(trace: Path, srv: GatedControlsServer) -> None:
    def invoke(*args: str, native: bool, receipt: Path | None = None):
        with tempfile.TemporaryDirectory(prefix="harnctl-cu-stream-") as tmp:
            root = Path(tmp).resolve()
            home, config, project, tmpdir = make_layout(root)
            env = build_env(home, config, tmpdir, srv.port)
            (config / "settings.json").write_text(json.dumps({"permissions": {"deny": ["Read"]}}))
            before = snapshot(root)
            start = srv.snap()
            prompt = args[-1]
            if prompt == WRITE_TAG:
                prompt += str(project / "denied.txt")
            flags = ["--no-session-persistence", *args[:-1], prompt]
            if native:
                # Native noninteractive print denies permission prompts by default.
                if "--permission-prompts" in flags:
                    i = flags.index("--permission-prompts")
                    del flags[i:i + 2]
                cmd = ["claude", "-p", "--output-format", "stream-json", "--verbose", *flags]
            else:
                cmd = harnctl_cmd("stream", receipt, *flags)
            proc = run_bounded(cmd, cwd=project, env=env)
            delta = normalize_delta(before, snapshot(root))
            assert_clean_residue(config, project, home, tmpdir)
            requests = srv.since(start)
            assert requests, (proc.stderr, proc.stdout)
            return proc, requests[0], delta

    def run(*args: str, receipt: Path | None = trace):
        native, _, expected = invoke(*args, native=True)
        proc, request, actual = invoke(*args, native=False, receipt=receipt)
        assert (native.returncode == 0) == (proc.returncode == 0), (native.stderr, proc.stderr)
        assert actual == expected, (actual, expected)
        return proc, request

    # Toggle only the settings source to show that the user deny rule takes effect.
    options = [
        "--append-system-prompt", "stream-append-marker",
        "--tools", "Read,Bash,Write",
        "--disallowed-tools", "Bash",
        "--max-budget-usd", "0.50",
        "--setting-sources",
    ]
    for source, expected in (("user", {"Write"}), ("", {"Read", "Write"})):
        proc, request = run(*options, source, "stream settings probe")
        _, init, _ = parse_stream_ndjson(proc)
        assert "stream-append-marker" in json.dumps(request["system"])
        assert set(init["tools"]) == expected, init["tools"]

    session = str(uuid.uuid4())
    schema = {"type": "object", "properties": {"ok": {"type": "boolean"}}, "required": ["ok"]}
    proc, request = run(
        "--system-prompt", "stream-replacement-marker",
        "--session-id", session,
        "--json-schema", json.dumps(schema),
        "STRUCTURED_PROBE",
    )
    _, init, result = parse_stream_ndjson(proc, expected_text='{"ok":true}')
    assert init["session_id"] == result["session_id"] == session
    assert "stream-replacement-marker" in json.dumps(request["system"])
    assert result["structured_output"] == {"ok": True}, result

    proc, _ = run("--permission-prompts", "none", WRITE_TAG)
    _, _, result = parse_stream_ndjson(proc)
    assert any(d["tool_name"] == "Write" for d in result["permission_denials"]), result

    proc, _ = run("--max-budget-usd", "0.00001", "budget probe", receipt=None)
    assert proc.returncode != 0 and "maximum budget" in proc.stderr.lower(), proc.stderr
    last = json.loads(proc.stdout.splitlines()[-1])["result"]
    assert last["type"] == "result" and last["event"]["is_error"] is True, last
    assert last["event"]["subtype"] == "error_max_budget_usd", last


def main() -> None:
    install_deadline(120)
    try:
        with tempfile.TemporaryDirectory() as tmp, GatedControlsServer() as srv:
            trace = TRACE_ARG or Path(tmp) / "trace.jsonl"
            if TRACE_ARG is None:
                trace.touch(mode=0o600)
            check_stream(trace, srv)
            assert not srv.blocked_reqs, srv.blocked_reqs
            receipts = [json.loads(line) for line in trace.read_text().splitlines()]
            seen = {
                control
                for row in receipts
                if row["harness"] == "claude" and row["namespace"] == "cli"
                and row["binding"] == "print.stream" and row["outcome"] == "streamed"
                for control in row["controls"]
            }
            assert set(MEMBERS) <= seen, set(MEMBERS) - seen
    finally:
        signal.alarm(0)


if __name__ == "__main__":
    main()
