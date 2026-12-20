"""Check harnctl validation and failures against isolated substitute executables."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

root = Path(__file__).resolve().parents[2]
binary = Path(os.environ.get("HARNCTL_BIN", root / "target/debug/harnctl")).resolve()
revision = json.loads((root / "inventory/claude/target.json").read_text())["revision"]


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
    print("0.0.0 (Claude Code)")
    sys.exit(0)
with open({str(calls)!r}, "a") as fh:
    fh.write(json.dumps(sys.argv[1:]) + "\\n")
mode = Path({str(mode_file)!r}).read_text().strip() if Path({str(mode_file)!r}).exists() else "ok"
if mode == "bad_json":
    print("not-json")
    sys.exit(0)
if mode == "result_error":
    print(json.dumps({{
        "type": "result",
        "subtype": "error_max_budget_usd",
        "is_error": True,
        "errors": ["budget cap hit"],
        "session_id": "s1",
        "stop_reason": "end_turn",
        "structured_output": {{"partial": 1}},
        "usage": {{"input_tokens": 3, "output_tokens": 2}},
    }}))
    sys.exit(1)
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
    print(json.dumps({{
        "type": "result",
        "subtype": "error_max_budget_usd",
        "is_error": True,
        "errors": ["stream err"],
        "session_id": "s1",
        "stop_reason": "end_turn",
        "usage": {{"input_tokens": 4, "output_tokens": 1}},
    }}))
    sys.exit(1)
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

        # cli.print preserves valid JSON result payloads even on is_error=true and exit!=0.
        mode_file.write_text("result_error", encoding="utf-8")
        err_doc_proc = run_cli(["claude", "--trace", "cli", "print", "hello"], env=env, cwd=work)
        assert err_doc_proc.returncode == 0, (err_doc_proc.returncode, err_doc_proc.stderr)
        err_doc = json.loads(err_doc_proc.stdout)
        assert err_doc["meta"] == dict(
            harness="claude", namespace="cli", binding="cli.print", implementation="cli", outcome="dispatched"
        ), err_doc["meta"]
        err_res = err_doc["result"]
        assert err_res["is_error"] is True and err_res["exit_code"] == 1, err_res
        assert err_res["session_id"] == "s1" and err_res["subtype"] == "error_max_budget_usd", err_res
        assert err_res["stop_reason"] == "end_turn" and err_res["errors"] == ["budget cap hit"], err_res
        assert err_res["structured_output"] == {"partial": 1}, err_res
        assert err_res["usage"] == {"input_tokens": 3, "output_tokens": 2}, err_res
        assert err_res["payload"]["errors"] == ["budget cap hit"], err_res

        # Fail-closed runtime error modes for cli.print (non-JSON / nonzero without JSON result).
        for mode, expected_err in (
            ("bad_json", "invalid JSON"),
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
        # Note: stream_error_result MUST still emit the terminal result event in native order before failing.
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
            if mode == "stream_error_result":
                streamed = [json.loads(l)["result"] for l in failed.stdout.splitlines() if l.strip()]
                assert [e["type"] for e in streamed] == ["system", "result"], streamed
                assert streamed[1]["session_id"] == "s1", streamed[1]
                assert streamed[1]["subtype"] == "error_max_budget_usd", streamed[1]
                assert streamed[1]["event"]["is_error"] is True, streamed[1]
                assert streamed[1]["event"]["errors"] == ["stream err"], streamed[1]
                assert streamed[1]["event"]["usage"] == {"input_tokens": 4, "output_tokens": 1}, streamed[1]
            traces = [json.loads(l) for l in failed.stderr.splitlines() if l.startswith("{")]
            assert traces == [
                dict(harness="claude", namespace="cli", binding="cli.print.stream", implementation="cli", outcome="unknown")
            ], (mode, traces)


def verify_fail_closed_responses(root: Path) -> None:
    mock_dir = root / "mock"
    mock_dir.mkdir(mode=0o700)
    fake_claude = mock_dir / "claude"
    fake_claude.write_text(
        f"""#!{sys.executable}\n"""
        """
import json, os, sys
mode = os.environ.get("MOCK_QUOTA_MODE", "error")
if sys.argv[1:] == ["--version"]:
    print(os.environ["CLAUDE_REVISION"] + " (Claude Code)")
    sys.exit(0)
print(json.dumps({"type": "control_response", "response": {"subtype": "success", "request_id": "init-0", "response": {}}}))
if mode == "inconsistent":
    print(json.dumps({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": "usage-1",
            "response": {
                "session": {"total_cost_usd": 0, "total_api_duration_ms": 0, "total_duration_ms": 1, "total_lines_added": 0, "total_lines_removed": 0, "model_usage": {}},
                "subscription_type": None,
                "rate_limits_available": False,
                "rate_limits": {"five_hour": {"utilization": 10, "resets_at": "2030-01-01T00:00:00Z"}},
                "behaviors": None
            }
        }
    }))
elif mode == "error":
    print(json.dumps({
        "type": "control_response",
        "response": {"subtype": "error", "request_id": "usage-1", "error": "get_usage failed"}
    }))
""",
        encoding="utf-8",
    )
    fake_claude.chmod(0o700)

    mock_env = {
        "PATH": str(mock_dir),
        "CLAUDE_REVISION": revision,
        "HOME": str(mock_dir),
        "TMPDIR": str(mock_dir),
        "CLAUDE_CONFIG_DIR": str(mock_dir),
    }
    for mode, reason in (
        ("inconsistent", "inconsistent get_usage payload"),
        ("error", "claude get_usage request failed"),
        ("missing", "missing get_usage control_response"),
    ):
        bad = subprocess.run(
            [str(binary), "claude", "stream-json", "account", "usage"],
            cwd=mock_dir,
            env={**mock_env, "MOCK_QUOTA_MODE": mode},
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=10,
            text=True,
        )
        assert reason in bad.stderr, (mode, bad.stderr)
        assert bad.returncode != 0 and not bad.stdout, (mode, bad.returncode, bad.stdout, bad.stderr)


class ClaudeGuards(unittest.TestCase):
    def test_print(self):
        verify_mock_guards()

    def test_stream_json_usage(self):
        with tempfile.TemporaryDirectory() as tmp:
            verify_fail_closed_responses(Path(tmp).resolve())

    def test_contracts(self):
        subprocess.run([sys.executable, "-B", Path(__file__).with_name("contracts.py"), binary],
                       check=True, timeout=60)

    def test_observers(self):
        subprocess.run(["node", Path(__file__).with_name("observers.mjs")], check=True, timeout=30)
