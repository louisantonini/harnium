"""Software tests for harnctl using stand-in Codex executables only."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

root = Path(__file__).resolve().parents[2]
binary = Path(os.environ.get("HARNCTL_BIN", root / "target/debug/harnctl")).resolve()
REVISION = json.loads((root / "catalog/codex/target.json").read_text())["revision"]


def run_cli(args, *, env, cwd):
    return subprocess.run([binary, *args], env=env, cwd=cwd, timeout=20, capture_output=True, text=True)


ALLOWED_KEYS = {
    "authenticated",
    "authType",
    "planType",
    "requiresOpenaiAuth",
    "usesCodexManagedCredentials",
}

FORBIDDEN_KEYS = {
    "email",
    "userId",
    "user_id",
    "workspaceName",
    "workspace_name",
    "workspaceRouting",
    "workspace_routing",
    "chatgptAccountId",
    "backendOrigin",
    "token",
    "accessToken",
    "access_token",
    "refreshToken",
    "refresh_token",
    "idToken",
    "id_token",
    "apiKey",
    "api_key",
}


def assert_sanitized(res, *, expected, forbidden_substrings=()):
    assert res.returncode == 0, (res.returncode, res.stderr)
    parsed = json.loads(res.stdout)
    assert parsed["meta"] == dict(
        harness="codex",
        namespace="app-server", binding="protocol.account.read",
        implementation="app-server",
        outcome="observed",
    )
    result = parsed["result"]
    assert set(result.keys()) == ALLOWED_KEYS, result
    assert not (set(result.keys()) & FORBIDDEN_KEYS), result
    assert result == expected, (result, expected)
    def iter_keys(node):
        if isinstance(node, dict):
            for k, v in node.items():
                yield k
                yield from iter_keys(v)
        elif isinstance(node, list):
            for item in node:
                yield from iter_keys(item)

    all_keys = set(iter_keys(parsed))
    assert not (all_keys & FORBIDDEN_KEYS), f"forbidden keys {all_keys & FORBIDDEN_KEYS} in {parsed}"
    combined = res.stdout + "\n" + res.stderr
    for secret in forbidden_substrings:
        assert secret not in combined, f"leaked sentinel {secret!r}"
    return parsed


class CodexGuards(unittest.TestCase):

    def test_session_frame_limit(self):
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp).resolve()
            fake = work / "codex"
            fake.write_text(f"""#!{sys.executable}
import json, sys
if sys.argv[1:] == ["--version"]:
    print("codex-cli {REVISION}")
    sys.exit(0)
for line in sys.stdin:
    msg = json.loads(line)
    if "id" not in msg:
        continue
    if msg["method"] == "initialize":
        result = dict(userAgent="codex-mock", codexHome="/tmp/mock", platformFamily="unix", platformOs="macos")
    elif msg["method"] == "thread/list":
        assert msg["params"]["useStateDbOnly"] is True
        assert "maxFrameBytes" not in msg["params"]
        row = dict(id="thread", preview="x" * (4 << 20), ephemeral=False, modelProvider="mock",
                   createdAt=1, updatedAt=1, cwd=msg["params"]["cwd"], cliVersion="{REVISION}", turns=[])
        result = dict(data=[row], nextCursor=None, backwardsCursor=None)
    else:
        sys.exit(98)
    print(json.dumps(dict(id=msg["id"], result=result)), flush=True)
""")
            fake.chmod(0o700)
            env = dict(os.environ, PATH=str(work) + os.pathsep + os.environ["PATH"])
            args = ["codex", "app-server", "session", "list", "--project", str(work), "--use-state-db-only"]
            small = run_cli(args, env=env, cwd=work)
            self.assertNotEqual(small.returncode, 0)
            self.assertIn("frame exceeded 4194304", small.stderr)
            for value in ("0", "-1", "abc"):
                invalid = run_cli([*args, "--max-frame-bytes", value], env=env, cwd=work)
                self.assertNotEqual(invalid.returncode, 0)
            large = run_cli([*args, "--max-frame-bytes", str(5 << 20)], env=env, cwd=work)
            self.assertEqual(large.returncode, 0, large.stderr)
            self.assertEqual(len(json.loads(large.stdout)["result"]["data"][0]["preview"]), 4 << 20)

    def test_account(self):
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp).resolve()
            proj = work / "proj"
            proj.mkdir()
            wire_log = work / "wire.jsonl"
            mode_file = work / "mode.txt"
            fake = work / "codex"
            fake.write_text(
                f"""#!{sys.executable}
import json, pathlib, sys
if sys.argv[1:] == ["--version"]:
    print("codex-cli {REVISION}")
    sys.exit(0)
if sys.argv[1:] != ["app-server", "--listen", "stdio://"]:
    sys.exit(98)
mode = pathlib.Path({str(mode_file)!r}).read_text().strip()
for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({{
            "id": msg["id"],
            "result": {{
                "userAgent": "codex/{REVISION}",
                "codexHome": {str(work)!r},
                "platformFamily": "unix",
                "platformOs": "macos"
            }}
        }}), flush=True)
    elif method == "initialized":
        continue
    elif method == "account/read":
        with open({str(wire_log)!r}, "a") as fh:
            fh.write(json.dumps({{"method": method, "params": msg.get("params")}}) + "\\n")
        if mode == "chatgpt_sensitive":
            result = {{
                "account": {{
                    "type": "chatgpt",
                    "email": "wire-secret@example.invalid",
                    "planType": "enterprise",
                    "workspaceName": "Top Secret Workspace",
                    "accessToken": "tok-wire-secret"
                }},
                "userId": "user-wire-secret",
                "requiresOpenaiAuth": True,
                "workspaceRouting": {{
                    "chatgptAccountId": "acct-wire-secret",
                    "backendOrigin": "https://wire-secret.example.invalid",
                    "accountRoutingOverride": "us"
                }}
            }}
            print(json.dumps({{"id": msg["id"], "result": result}}), flush=True)
        elif mode == "bedrock":
            print(json.dumps({{
                "id": msg["id"],
                "result": {{
                    "account": {{"type": "amazonBedrock", "usesCodexManagedCredentials": True}},
                    "userId": None,
                    "requiresOpenaiAuth": False,
                    "workspaceRouting": None
                }}
            }}), flush=True)
        elif mode == "gcp":
            print(json.dumps({{
                "id": msg["id"],
                "result": {{
                    "account": {{"type": "gcp"}},
                    "userId": None,
                    "requiresOpenaiAuth": False,
                    "workspaceRouting": None
                }}
            }}), flush=True)
        elif mode == "malformed":
            print(json.dumps({{
                "id": msg["id"],
                "result": {{
                    "account": {{"type": "chatgpt", "planType": "leaked-email@example.invalid"}},
                    "userId": None,
                    "requiresOpenaiAuth": True,
                    "workspaceRouting": None
                }}
            }}), flush=True)
        elif mode == "rpc_error":
            print(json.dumps({{
                "id": msg["id"],
                "error": {{"code": -32603, "message": "mock account error"}}
            }}), flush=True)
"""
            )
            fake.chmod(0o700)
            env = dict(PATH=str(work), HOME=str(work), CODEX_HOME=str(work))

            mode_file.write_text("chatgpt_sensitive")
            res = run_cli(["codex", "app-server", "account", "read"], env=env, cwd=proj)
            assert_sanitized(
                res,
                expected={
                    "authenticated": True,
                    "authType": "chatgpt",
                    "planType": "enterprise",
                    "requiresOpenaiAuth": True,
                    "usesCodexManagedCredentials": None,
                },
                forbidden_substrings=(
                    "wire-secret@example.invalid",
                    "Top Secret Workspace",
                    "tok-wire-secret",
                    "user-wire-secret",
                    "acct-wire-secret",
                    "wire-secret.example.invalid",
                ),
            )

            mode_file.write_text("bedrock")
            res_bedrock = run_cli(["codex", "app-server", "account", "read"], env=env, cwd=proj)
            assert_sanitized(
                res_bedrock,
                expected={
                    "authenticated": True,
                    "authType": "amazonBedrock",
                    "planType": None,
                    "requiresOpenaiAuth": False,
                    "usesCodexManagedCredentials": True,
                },
            )

            mode_file.write_text("gcp")
            res_gcp = run_cli(["codex", "app-server", "account", "read"], env=env, cwd=proj)
            assert_sanitized(
                res_gcp,
                expected={
                    "authenticated": True,
                    "authType": "gcp",
                    "planType": None,
                    "requiresOpenaiAuth": False,
                    "usesCodexManagedCredentials": None,
                },
            )

            mode_file.write_text("malformed")
            res_bad = run_cli(["codex", "app-server", "account", "read"], env=env, cwd=proj)
            assert res_bad.returncode != 0 and not res_bad.stdout

            mode_file.write_text("rpc_error")
            res_err = run_cli(["codex", "app-server", "account", "read"], env=env, cwd=proj)
            assert res_err.returncode != 0 and not res_err.stdout and "mock account error" in res_err.stderr

            # Verify every wire request sent refreshToken=False explicitly.
            wire_calls = [json.loads(line) for line in wire_log.read_text().splitlines() if line.strip()]
            assert len(wire_calls) == 5, wire_calls
            assert all(call == {"method": "account/read", "params": {"refreshToken": False}} for call in wire_calls), wire_calls

    def test_effort(self):
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp).resolve()
            calls = work / "calls.jsonl"
            fake = work / "codex"
            fake.write_text(
                f"""#!{sys.executable}
import json, sys
if sys.argv[1:] == ["--version"]:
    print("codex-cli {REVISION}")
    sys.exit(0)
with open({str(calls)!r}, "a") as fh:
    fh.write(json.dumps(sys.argv[1:]) + "\\n")
print(json.dumps(sys.argv[1:]))
sys.exit(42)
"""
            )
            fake.chmod(0o700)
            env = dict(PATH=str(work), HOME=str(work), CODEX_HOME=str(work))
            valid_id = "019e72f4-e09a-70f2-b2c2-a153a57b8cc0"

            # Reject invalid values, duplicates, and conflicting native overrides before invoking codex.
            for bad in (
                ["codex", "cli", "launch", "--effort"],
                ["codex", "cli", "launch", "--effort", "invalid"],
                ["codex", "cli", "launch", "--effort", "HIGH"],
                ["codex", "cli", "launch", "--effort", "low", "--effort", "high"],
                ["codex", "cli", "launch", "--effort", "high", "--", "--effort", "low"],
                ["codex", "cli", "launch", "--effort", "high", "--", "-c", "model_reasoning_effort=low"],
                ["codex", "cli", "launch", "--effort", "high", "--", "--config", "model_reasoning_effort=low"],
                ["codex", "cli", "launch", "--effort", "high", "--", "--config=model_reasoning_effort=low"],
                ["codex", "cli", "launch", "--effort", "high", "--", "-cmodel_reasoning_effort=low"],
                ["codex", "cli", "launch", "--effort", "high", "--", "-c=model_reasoning_effort=low"],
            ):
                res = run_cli(bad, env=env, cwd=work)
                assert res.returncode != 0, (bad, res.stdout, res.stderr)
            assert not calls.exists(), "invalid or conflicting --effort must fail before invoking codex"

            # Valid invocations preserve exact argv and native exit code 42.
            expected_invocations = [
                (
                    ["codex", "cli", "launch", "--effort", "high", "--", "--no-daemon"],
                    ["-c", "model_reasoning_effort=high", "--no-daemon"],
                ),
                (
                    [
                        "codex",
                        "cli",
                        "launch",
                        "--model",
                        "gpt-5.4",
                        "--effort",
                        "low",
                        "--",
                        "--no-daemon",
                        "-c",
                        "model_reasoning_summary=concise",
                    ],
                    [
                        "--model",
                        "gpt-5.4",
                        "-c",
                        "model_reasoning_effort=low",
                        "--no-daemon",
                        "-c",
                        "model_reasoning_summary=concise",
                    ],
                ),
                (
                    ["codex", "cli", "launch", "--resume", valid_id, "--effort", "xhigh", "--", "--no-daemon"],
                    ["resume", valid_id, "-c", "model_reasoning_effort=xhigh", "--no-daemon"],
                ),
                (
                    ["codex", "cli", "launch", "--fork", valid_id, "--effort", "minimal", "--", "--no-daemon"],
                    ["fork", valid_id, "-c", "model_reasoning_effort=minimal", "--no-daemon"],
                ),
                (
                    ["codex", "cli", "launch", "--", "-c", "model_reasoning_effort=high"],
                    ["-c", "model_reasoning_effort=high"],
                ),
            ]
            for cli_args, expected_argv in expected_invocations:
                res = run_cli(cli_args, env=env, cwd=work)
                assert res.returncode == 42, (cli_args, res.returncode, res.stderr)
                assert json.loads(res.stdout) == expected_argv, (cli_args, res.stdout, expected_argv)

            recorded = [json.loads(line) for line in calls.read_text().splitlines() if line.strip()]
            assert recorded == [argv for _, argv in expected_invocations], recorded

    def test_exec(self):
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
    print(json.dumps({{"type": "item.completed", "item": {{"id": "msg-1", "type": "agent_message", "text": "partial"}}}}))
    print(json.dumps({{"type": "error", "message": "upstream warning"}}))
    print(json.dumps({{"type": "turn.failed", "error": {{"message": "mock turn failure", "code": "rate_limit"}}}}))
    sys.exit(1)
if mode == "stream_error":
    print(json.dumps({{"type": "thread.started", "thread_id": "t-stream-err"}}))
    print(json.dumps({{"type": "turn.started"}}))
    print(json.dumps({{"type": "error", "message": "mock stream error"}}))
    sys.exit(0)
if mode == "malformed_json":
    print(json.dumps({{"type": "thread.started", "thread_id": "t-mal"}}))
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
    sys.stderr.write("Authorization: Bearer topsecret_tok mock fatal stderr\\n")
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
            for member_id, param_name in (
                ("launch.exec.output_schema", "output-schema"),
                ("launch.exec.ephemeral", "ephemeral"),
                ("launch.exec.skip_git_repo_check", "skip-git-repo-check"),
                ("launch.exec.strict_config", "strict-config"),
            ):
                entry = gated_res["interfaces"]["cli"][member_id]
                assert entry["implemented"] is True, entry
                assert entry["available"] is True, entry
                assert entry["command"] == "cli exec", entry
                assert entry["parameter"] == param_name, entry
                assert entry["native_member"] == member_id, entry
            assert "launch.exec.cd" not in gated_res["interfaces"]["cli"]
            assert "launch.exec.cwd" not in gated_res["interfaces"]["cli"]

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

            # Fail-closed runtime error modes preserve native events & failure semantics with nonzero exit.
            for mode, expected_err, expected_kind, expected_events, expected_exit, expected_tid in (
                ("turn_failed", "mock turn failure", "turn_failed", 5, 1, "t-fail"),
                ("stream_error", "mock stream error", "stream_error", 3, 0, "t-stream-err"),
                ("malformed_json", "invalid JSONL", "invalid_jsonl", 1, 0, "t-mal"),
                ("missing_turn_completed", "without turn.completed", "incomplete_stream", 2, 0, "t-trunc"),
                ("missing_thread_started", "missing thread.started", "incomplete_stream", 1, 0, None),
                ("nonzero", "mock fatal stderr", "process_exit", 0, 2, None),
            ):
                mode_file.write_text(mode, encoding="utf-8")
                failed = run_cli(["codex", "--trace", "cli", "exec", "hello"], env=env, cwd=work)
                assert failed.returncode != 0, (mode, failed.stdout, failed.stderr)
                assert expected_err in failed.stderr, (mode, failed.stderr)
                assert "topsecret_tok" not in failed.stdout and "topsecret_tok" not in failed.stderr
                payload = json.loads(failed.stdout)
                assert payload["meta"] == dict(
                    harness="codex",
                    namespace="cli", binding="launch.exec",
                    implementation="cli",
                    outcome="unknown",
                ), (mode, payload["meta"])
                res = payload["result"]
                assert res["status"] == "failed", (mode, res)
                assert res["exit_code"] == expected_exit, (mode, res)
                assert res["thread_id"] == expected_tid, (mode, res)
                assert len(res["events"]) == expected_events, (mode, res)
                assert res["error"]["kind"] == expected_kind, (mode, res["error"])
                assert expected_err in res["error"]["message"], (mode, res["error"])
                if mode == "turn_failed":
                    assert res["text"] == "partial"
                    assert res["error"]["native_error"] == {"message": "mock turn failure", "code": "rate_limit"}
                    assert res["error"]["stream_error"] == {"type": "error", "message": "upstream warning"}
                if mode == "malformed_json":
                    assert res["error"]["parse_error"]["line"] == 2
                if mode == "nonzero":
                    assert res["error"]["stderr"] == "Authorization: Bearer <redacted> mock fatal stderr"
                trace_records = [json.loads(l) for l in failed.stderr.splitlines() if l.startswith("{")]
                assert len(trace_records) == 1, (mode, failed.stderr)
                assert trace_records[0] == dict(
                    harness="codex",
                    namespace="cli", binding="launch.exec",
                    implementation="cli",
                    outcome="unknown",
                ), (mode, trace_records[0])

    def test_instructions(self):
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

    def test_help_and_discovery(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = proj = codex_home = Path(tmp).resolve()
            fake = root / "codex"
            fake.write_text(f"#!/bin/sh\necho 'codex-cli {REVISION}'\n")
            fake.chmod(0o700)
            env = dict(PATH=str(root), HOME=str(root), CODEX_HOME=str(root))
            # Root help lists both harnesses.
            root_help = run_cli(["--help"], env=env, cwd=proj)
            assert root_help.returncode == 0, root_help.stderr
            assert "claude" in root_help.stdout and "codex" in root_help.stdout
            assert not root_help.stderr

            # Harness help lists bindings, interface groups, and harness guidance, and emits no trace.
            codex_help = run_cli(["codex", "--trace", "--help"], env=env, cwd=proj)
            assert codex_help.returncode == 0, codex_help.stderr
            assert "harnctl codex" in codex_help.stdout
            assert "bindings" in codex_help.stdout
            assert "cli" in codex_help.stdout and "exec" in codex_help.stdout and "launch" in codex_help.stdout
            assert "process" in codex_help.stdout and "instance" in codex_help.stdout
            assert "app-server" in codex_help.stdout and "session" in codex_help.stdout
            assert "rollout" in codex_help.stdout
            normalized_help = " ".join(codex_help.stdout.split())
            assert "Use cli launch for an interactive session or cli exec for a non-interactive request. Use process instance list to find local processes." in normalized_help
            assert not codex_help.stderr

            # Interface-scoped help filters commands by interface prefix and emits no trace.
            for iface, expected_cmd, excluded_cmd in (
                ("cli", "  launch ", "  instance "),
                ("process", "  instance ", "  launch "),
                ("app-server", "  session ", "  launch "),
            ):
                iface_help = run_cli(["codex", "--trace", iface, "--help"], env=env, cwd=proj)
                assert iface_help.returncode == 0, (iface, iface_help.stderr)
                usage_lines = [line for line in iface_help.stdout.splitlines() if line.startswith("  ")]
                assert any(expected_cmd in line for line in usage_lines), (iface, usage_lines)
                assert not any(excluded_cmd in line for line in usage_lines), (iface, usage_lines)
                assert not iface_help.stderr

            # Command help prints clap usage and emits no trace.
            cap_help = run_cli(["codex", "--trace", "bindings", "--help"], env=env, cwd=proj)
            assert cap_help.returncode == 0, cap_help.stderr
            assert "Usage: harnctl codex bindings" in cap_help.stdout
            assert not cap_help.stderr

            launch_help = run_cli(["codex", "--trace", "cli", "launch", "--help"], env=env, cwd=proj)
            assert launch_help.returncode == 0, launch_help.stderr
            assert "Usage: harnctl codex cli launch" in launch_help.stdout
            assert "--model <MODEL>" in launch_help.stdout
            assert "[CODEX_ARGS]..." in launch_help.stdout
            assert not launch_help.stderr

            # Unknown and legacy unprefixed commands fail cleanly (no legacy aliases).
            for legacy in (
                ["nonexistent"],
                ["launch"],
                ["exec", "hi"],
                ["instance", "list", "--project", str(proj)],
                ["session", "list", "--project", str(proj)],
                ["turn", "start", "--socket", str(root / "missing.sock"), "--thread", "t1", "hi"],
                ["hooks", "session-start", "--codex-home", str(codex_home), "--command", "echo ok"],
            ):
                unknown = run_cli(["codex", *legacy], env=env, cwd=proj)
                assert unknown.returncode != 0 and not unknown.stdout, (legacy, unknown.returncode, unknown.stdout, unknown.stderr)
                assert "unknown command" in unknown.stderr, (legacy, unknown.stderr)
            unknown_help = run_cli(["codex", "hooks", "session-start", "--help"], env=env, cwd=proj)
            assert unknown_help.returncode != 0 and "unknown interface or command" in unknown_help.stderr, unknown_help.stderr

            # Codex bindings with --trace to stderr.
            traced = run_cli(["codex", "--trace", "bindings"], env=env, cwd=proj)
            assert traced.returncode == 0, traced.stderr
            payload = json.loads(traced.stdout)
            assert payload["meta"] == dict(
                harness="codex", namespace="discovery", binding="bindings", implementation="discovery", outcome="observed"
            )
            assert json.loads(traced.stderr.strip()) == payload["meta"]

            res = payload["result"]
            assert res["harness"] == "codex"
            assert res["installed_version"] == REVISION
            assert res["reference_version"] == REVISION
            assert res["version_match"] is True
            entries = [b for group in res["interfaces"].values() for b in group.values()]
            native = sum(b["native_member"] is not None for b in entries)
            assert res["counts"] == dict(commands=len(res["commands"]), implemented=len(entries),
                                         native=native, derived=len(entries) - native)
            for path, key in res["commands"].items():
                assert res["interfaces"]["discovery" if path == "bindings" else path.split()[0]][key]["contract"]["command"] == path
            assert res["interfaces"]["discovery"]["bindings"]["implemented"] is True
            assert res["interfaces"]["discovery"]["bindings"]["available"] is True
            assert res["interfaces"]["cli"]["launch.interactive"]["implemented"] is True
            assert res["interfaces"]["cli"]["launch.interactive"]["available"] is True
            assert res["interfaces"]["cli"]["launch.interactive"]["command"] == "cli launch"
            assert res["interfaces"]["cli"]["launch.interactive"]["contract"]["output"]["mode"] == "handoff"
            assert res["interfaces"]["cli"]["launch.control.model"]["implemented"] is True
            assert res["interfaces"]["cli"]["launch.control.model"]["available"] is True
            assert res["interfaces"]["cli"]["launch.control.model"]["command"] == "cli launch"
            assert res["interfaces"]["cli"]["launch.control.model"]["parameter"] == "model"
            assert res["interfaces"]["cli"]["launch.control.resume"]["implemented"] is True
            assert res["interfaces"]["cli"]["launch.control.resume"]["available"] is True
            assert res["interfaces"]["cli"]["launch.control.fork"]["implemented"] is True
            assert res["interfaces"]["cli"]["launch.control.fork"]["available"] is True
            assert res["interfaces"]["cli"]["launch.exec"]["implemented"] is True
            assert res["interfaces"]["cli"]["launch.exec"]["available"] is True
            for name, binding in ((k,v) for entries in res["interfaces"].values() for k,v in entries.items()):
                assert binding["implemented"] is True, name
                assert binding["available"] is (None if binding["requires_instance"] else True), name

            # --trace=PATH appends JSON receipts to a file.
            trace_file = root / "trace.jsonl"
            if not trace_file.exists():
                trace_file.touch(mode=0o600)
            to_file = run_cli(["codex", f"--trace={trace_file}", "bindings"], env=env, cwd=proj)
            assert to_file.returncode == 0, to_file.stderr
            assert not to_file.stderr

            assert payload["meta"] in [json.loads(line) for line in trace_file.read_text().splitlines()]

    def test_launch(self):
        with tempfile.TemporaryDirectory() as tmp:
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
print(json.dumps(sys.argv[1:]))
sys.exit(42)
"""
            )
            fake.chmod(0o700)
            env = dict(PATH=str(work), HOME=str(work), CODEX_HOME=str(work))

            gated = run_cli(["codex", "--trace", "bindings"], env=env, cwd=work)
            assert gated.returncode == 0, gated.stderr
            gated_payload = json.loads(gated.stdout)
            assert json.loads(gated.stderr.strip()) == gated_payload["meta"]
            gated_res = gated_payload["result"]
            assert gated_res["installed_version"] == "0.178.0"
            assert gated_res["version_match"] is False
            fake.write_text(fake.read_text().replace("0.178.0", REVISION))
            current = run_cli(["codex", "bindings"], env=env, cwd=work)
            assert gated_res["counts"] == json.loads(current.stdout)["result"]["counts"]
            fake.write_text(fake.read_text().replace(REVISION, "0.178.0"))
            assert "verified" not in gated_res["interfaces"]["discovery"]["bindings"]
            assert gated_res["interfaces"]["cli"]["launch.interactive"]["available"] is True
            assert gated_res["interfaces"]["cli"]["launch.control.model"]["available"] is True
            assert gated_res["interfaces"]["app-server"]["session.thread.list"]["available"] is False

            # Guarded failures must reject before launching codex.
            for bad in (
                ["cli", "launch", "--model"],
                ["cli", "launch", "--model", ""],
                ["cli", "launch", "--model", "gpt 5"],
                ["cli", "launch", "--model", "gpt\n5"],
                ["cli", "launch", "--model=-foo"],
                ["cli", "launch", "--model", "a", "--model", "b"],
                ["cli", "launch", "--no-daemon"],
                ["cli", "launch", "--model", "a", "--", "--model", "b"],
                ["cli", "launch", "--model", "a", "--", "--model=b"],
                ["cli", "launch", "--model", "a", "--", "-m", "b"],
                ["cli", "launch", "--model", "a", "--", "-m=b"],
                ["cli", "launch", "--model", "a", "--", "-mb"],
                ["cli", "launch", "--model", "a", "--", "-c", "model=b"],
                ["cli", "launch", "--model", "a", "--", "--config", "model=b"],
                ["cli", "launch", "--model", "a", "--", "--config=model=b"],
                ["cli", "launch", "--model", "a", "--", "-cmodel=b"],
                ["cli", "launch", "--model", "a", "--", "-c", "model = b"],
                ["cli", "launch", "--", "resume"],
                ["cli", "launch", "--", "resume", "--last"],
                ["cli", "launch", "--", "--no-daemon", "resume"],
                ["cli", "launch", "--", "fork"],
                ["cli", "launch", "--", "-C", str(work), "fork", "--last"],
                ["cli", "launch", "--", "exec", "hi"],
                ["cli", "launch", "--", "e", "hi"],
                ["cli", "launch", "--", "login"],
                ["cli", "launch", "--", "--codex-run-as-apply-patch"],
            ):
                res = run_cli(["codex", *bad], env=env, cwd=work)
                assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stderr)
            assert not calls.exists(), "invalid launch arguments must fail before exec"

            # Valid handoff preserves argv without shell expansion, exit status, stdout, and trace receipt.
            handoff = run_cli(
                [
                    "codex",
                    "--trace",
                    "cli",
                    "launch",
                    "--model",
                    "gpt-5",
                    "--",
                    "--no-daemon",
                    "-c",
                    "model_reasoning_effort=high",
                    "--",
                    "resume $not_expanded",
                ],
                env=env,
                cwd=work,
            )
            assert handoff.returncode == 42, (handoff.returncode, handoff.stderr)
            assert json.loads(handoff.stdout) == [
                "--model",
                "gpt-5",
                "--no-daemon",
                "-c",
                "model_reasoning_effort=high",
                "--",
                "resume $not_expanded",
            ]
            assert json.loads(handoff.stderr.strip()) == dict(
                harness="codex", namespace="cli", binding="launch.interactive",
                implementation="cli",
                outcome="handoff_requested",
                controls=["launch.control.model"],
            )

            # Unrecognized version fails and records unknown trace outcome.
            fake.write_text("#!/bin/sh\necho 'garbage output string'\n")
            bad = run_cli(["codex", "--trace", "bindings"], env=env, cwd=work)
            assert bad.returncode != 0 and not bad.stdout
            trace_lines = [l for l in bad.stderr.splitlines() if l.startswith("{")]
            assert len(trace_lines) == 1
            assert json.loads(trace_lines[0]) == dict(
                harness="codex", namespace="discovery", binding="bindings", implementation="discovery", outcome="unknown"
            )

    def test_launch_policy(self):
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp).resolve()
            calls = work / "calls.jsonl"
            fake = work / "codex"
            fake.write_text(
                f"""#!{sys.executable}
import json, sys
if sys.argv[1:] == ["--version"]:
    print("codex-cli {REVISION}")
    sys.exit(0)
with open({str(calls)!r}, "a") as fh:
    fh.write(json.dumps(sys.argv[1:]) + "\\n")
print(json.dumps(sys.argv[1:]))
sys.exit(42)
""",
                encoding="utf-8",
            )
            fake.chmod(0o700)
            env = dict(PATH=str(work), HOME=str(work), CODEX_HOME=str(work))

            valid_id = "019e72f4-e09a-70f2-b2c2-a153a57b8cc0"

            for bad in (
                ["cli", "launch", "--sandbox"],
                ["cli", "launch", "--sandbox", ""],
                ["cli", "launch", "--sandbox", "full-access"],
                ["cli", "launch", "--sandbox", "read-only", "--sandbox", "workspace-write"],
                ["cli", "launch", "--approval-policy"],
                ["cli", "launch", "--approval-policy", ""],
                ["cli", "launch", "--approval-policy", "untrusted"],
                ["cli", "launch", "--approval-policy", "on-failure"],
                ["cli", "launch", "--approval-policy", "on-request", "--approval-policy", "never"],
                ["cli", "launch", "--dangerously-bypass-approvals-and-sandbox"],
                ["cli", "launch", "--yolo"],
                ["cli", "launch", "--approve-for-me"],
                ["cli", "launch", "--not-so-yolo"],
                ["cli", "launch", "--dangerously-bypass-hook-trust"],
                ["cli", "launch", "--sandbox", "read-only", "--", "--sandbox", "workspace-write"],
                ["cli", "launch", "--sandbox", "read-only", "--", "--sandbox=workspace-write"],
                ["cli", "launch", "--sandbox", "read-only", "--", "-s", "workspace-write"],
                ["cli", "launch", "--sandbox", "read-only", "--", "-s=workspace-write"],
                ["cli", "launch", "--sandbox", "read-only", "--", "-sworkspace-write"],
                ["cli", "launch", "--sandbox", "read-only", "--", "-c", "sandbox_mode=workspace-write"],
                ["cli", "launch", "--sandbox", "read-only", "--", "--config=sandbox_mode=workspace-write"],
                ["cli", "launch", "--sandbox", "read-only", "--", "-csandbox_mode=workspace-write"],
                ["cli", "launch", "--sandbox", "read-only", "--", "--approve-for-me"],
                ["cli", "launch", "--sandbox", "read-only", "--", "--not-so-yolo"],
                ["cli", "launch", "--sandbox", "read-only", "--", "--dangerously-bypass-approvals-and-sandbox"],
                ["cli", "launch", "--sandbox", "read-only", "--", "--yolo"],
                ["cli", "launch", "--sandbox", "read-only", "--", "--cloud"],
                ["cli", "launch", "--sandbox", "read-only", "--", "--env", "env_1"],
                ["cli", "launch", "--approval-policy", "on-request", "--", "--ask-for-approval", "never"],
                ["cli", "launch", "--approval-policy", "on-request", "--", "--ask-for-approval=never"],
                ["cli", "launch", "--approval-policy", "on-request", "--", "-a", "never"],
                ["cli", "launch", "--approval-policy", "on-request", "--", "-a=never"],
                ["cli", "launch", "--approval-policy", "on-request", "--", "-anever"],
                ["cli", "launch", "--approval-policy", "on-request", "--", "-c", "approval_policy=never"],
                ["cli", "launch", "--approval-policy", "on-request", "--", "--config=approval_policy=never"],
                ["cli", "launch", "--approval-policy", "on-request", "--", "-capproval_policy=never"],
                ["cli", "launch", "--approval-policy", "on-request", "--", "--approve-for-me"],
                ["cli", "launch", "--approval-policy", "on-request", "--", "--not-so-yolo"],
                [
                    "cli","launch",
                    "--approval-policy",
                    "on-request",
                    "--",
                    "--dangerously-bypass-approvals-and-sandbox",
                ],
                ["cli", "launch", "--approval-policy", "on-request", "--", "--yolo"],
                ["cli", "launch", "--approval-policy", "on-request", "--", "--cloud"],
                ["cli", "launch", "--approval-policy", "on-request", "--", "--env=env_1"],
            ):
                res = run_cli(["codex", *bad], env=env, cwd=work)
                assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stderr)
            assert not calls.exists(), "invalid or conflicting sandbox/approval args must fail before exec"

            # Valid composition with --resume, --model, non-conflicting -c note, and nested -- prompt.
            handoff = run_cli(
                [
                    "codex",
                    "--trace",
                    "cli",
                    "launch",
                    "--resume",
                    valid_id,
                    "--model",
                    "gpt-5",
                    "--sandbox",
                    "workspace-write",
                    "--approval-policy",
                    "never",
                    "--",
                    "--no-daemon",
                    "-c",
                    "note=--sandbox",
                    "--",
                    "--sandbox",
                ],
                env=env,
                cwd=work,
            )
            assert handoff.returncode == 42, (handoff.returncode, handoff.stderr)
            assert json.loads(handoff.stdout) == [
                "resume",
                valid_id,
                "--model",
                "gpt-5",
                "--sandbox",
                "workspace-write",
                "--ask-for-approval",
                "never",
                "--no-daemon",
                "-c",
                "note=--sandbox",
                "--",
                "--sandbox",
            ]
            assert json.loads(handoff.stderr.strip()) == dict(
                harness="codex",
                namespace="cli", binding="launch.interactive",
                implementation="cli",
                outcome="handoff_requested",
                controls=[
                    "launch.control.model",
                    "launch.control.resume",
                    "launch.control.sandbox",
                    "launch.control.approval_policy",
                ],
            )

    def test_resume(self):
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp).resolve()
            calls = work / "calls.jsonl"
            fake = work / "codex"
            fake.write_text(
                f"""#!{sys.executable}
import json, sys
if sys.argv[1:] == ["--version"]:
    print("codex-cli {REVISION}")
    sys.exit(0)
with open({str(calls)!r}, "a") as fh:
    fh.write(json.dumps(sys.argv[1:]) + "\\n")
print(json.dumps(sys.argv[1:]))
sys.exit(42)
"""
            )
            fake.chmod(0o700)
            env = dict(PATH=str(work), HOME=str(work), CODEX_HOME=str(work))

            valid_id = "019e72f4-e09a-70f2-b2c2-a153a57b8cc0"
            valid_id_2 = "019e72f4-e09a-70f2-b2c2-a153a57b8cc1"

            for bad in (
                ["cli", "launch", "--resume"],
                ["cli", "launch", "--fork"],
                ["cli", "launch", "--resume", ""],
                ["cli", "launch", "--fork", ""],
                ["cli", "launch", "--resume", "my-session-name"],
                ["cli", "launch", "--fork", "my-session-name"],
                ["cli", "launch", "--resume=--last"],
                ["cli", "launch", "--fork=--last"],
                ["cli", "launch", "--resume", "019e72f4-e09a-70f2-b2c2-a153a57b8cc"],
                ["cli", "launch", "--resume", valid_id, "--fork", valid_id_2],
                ["cli", "launch", "--resume", valid_id, "--resume", valid_id_2],
                ["cli", "launch", "--fork", valid_id, "--fork", valid_id_2],
                ["cli", "launch", "--resume", valid_id, "--", "--last"],
                ["cli", "launch", "--fork", valid_id, "--", "--last"],
                ["cli", "launch", "--resume", valid_id, "--", "--all"],
                ["cli", "launch", "--fork", valid_id, "--", "--all"],
                ["cli", "launch", "--resume", valid_id, "--", "--include-non-interactive"],
                ["cli", "launch", "--fork", valid_id, "--", "--include-non-interactive"],
                ["cli", "launch", "--resume", valid_id, "--", "--worktree"],
                ["cli", "launch", "--fork", valid_id, "--", "--cloud"],
                ["cli", "launch", "--fork", valid_id, "--", "--env", "env_123"],
                ["cli", "launch", "--fork", valid_id, "--", "--env=env_123"],
                ["cli", "launch", "--resume", valid_id, "--", "resume"],
                ["cli", "launch", "--fork", valid_id, "--", "fork"],
                ["cli", "launch", "--resume", valid_id, "--", "exec", "hi"],
                ["cli", "launch", "--resume", valid_id, "--", "--resume"],
                ["cli", "launch", "--fork", valid_id, "--", "--fork"],
                ["cli", "launch", "--resume", valid_id, "--model", "gpt-5", "--", "-m", "o3"],
                ["cli", "launch", "--fork", valid_id, "--model", "gpt-5", "--", "-c", "model=o3"],
            ):
                res = run_cli(["codex", *bad], env=env, cwd=work)
                assert res.returncode != 0 and not res.stdout, (bad, res.returncode, res.stderr)
            assert not calls.exists(), "invalid or conflicting resume/fork args must fail before exec"

            # Valid --resume handoff preserves exact argv, nested -- prompt, exit status, and trace receipt.
            resume_handoff = run_cli(
                [
                    "codex",
                    "--trace",
                    "cli",
                    "launch",
                    "--resume",
                    valid_id,
                    "--",
                    "--no-daemon",
                    "-c",
                    "note=--last",
                    "--",
                    "--last",
                ],
                env=env,
                cwd=work,
            )
            assert resume_handoff.returncode == 42, (resume_handoff.returncode, resume_handoff.stderr)
            assert json.loads(resume_handoff.stdout) == [
                "resume",
                valid_id,
                "--no-daemon",
                "-c",
                "note=--last",
                "--",
                "--last",
            ]
            assert json.loads(resume_handoff.stderr.strip()) == dict(
                harness="codex",
                namespace="cli", binding="launch.interactive",
                implementation="cli",
                outcome="handoff_requested",
                controls=["launch.control.resume"],
            )

            # Valid --fork handoff composes with --model and --worktree without shell expansion.
            fork_handoff = run_cli(
                [
                    "codex",
                    "--trace",
                    "cli",
                    "launch",
                    "--fork",
                    valid_id,
                    "--model",
                    "gpt-5",
                    "--",
                    "--worktree",
                    "--no-daemon",
                    "follow up $not_expanded",
                ],
                env=env,
                cwd=work,
            )
            assert fork_handoff.returncode == 42, (fork_handoff.returncode, fork_handoff.stderr)
            assert json.loads(fork_handoff.stdout) == [
                "fork",
                valid_id,
                "--model",
                "gpt-5",
                "--worktree",
                "--no-daemon",
                "follow up $not_expanded",
            ]
            assert json.loads(fork_handoff.stderr.strip()) == dict(
                harness="codex",
                namespace="cli", binding="launch.interactive",
                implementation="cli",
                outcome="handoff_requested",
                controls=["launch.control.model", "launch.control.fork"],
            )

    def test_stale_revision_blocks_dispatch(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            codex = root / "codex"
            codex.write_text("""#!/bin/sh
if [ "$1" = "--version" ]; then echo "codex-cli 0.178.0"; exit 0; fi
echo called >> "$HOME/calls"
exit 99
""")
            codex.chmod(0o700)
            env = dict(PATH=str(root), HOME=str(root), CODEX_HOME=str(root))
            tid = "019a1234-5678-7abc-8def-0123456789ab"
            project = ["--project", str(root)]
            socket = ["--socket", str(root / "missing.sock")]
            thread = [*socket, "--thread", tid]
            commands = [
                ["process", "instance", "list", *project],
                ["app-server", "account", "read"],
                ["app-server", "account", "rate-limits"],
                ["app-server", "collaboration-mode", "list"],
                ["app-server", "mcp", "status", *project],
                ["app-server", "model", "list"],
                ["app-server", "skills", "list", *project],
                ["app-server", "session", "list", *project],
                ["app-server", "session", "read", *project, tid],
                ["app-server", "session", "turns", *project, tid],
                ["app-server", "session", "items", *project, tid],
                ["app-server", "session", "items", "read", *project, tid, "--turn", "t1", "--item", "i1"],
                ["app-server", "session", "loaded", *socket],
                ["app-server", "session", "compact", *thread],
                ["app-server", "subagents", "list", *project, tid],
                ["app-server", "thread", "settings", *thread],
                ["app-server", "turn", "status", *thread],
                ["app-server", "turn", "start", *thread, "hi"],
                ["app-server", "turn", "interrupt", *thread, "--turn", "u1"],
                ["app-server", "turn", "steer", *thread, "--turn", "u1", "hi"],
            ]
            for name in (
                "session-start",
                "user-prompt-submit",
                "pre-tool-use",
                "session-end",
                "pre-compact",
                "subagent-start",
                "subagent-stop",
            ):
                commands.append(["app-server", "hooks", name, "--codex-home", str(root),
                                 "--command", "echo ok", *project])
            for args in commands:
                with self.subTest(command=args):
                    result = run_cli(["codex", *args], env=env, cwd=root)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertFalse(result.stdout)
                    self.assertIn("unsupported Codex revision", result.stderr)
                    self.assertFalse((root / "calls").exists())

    def test_hook_registrations_help_discovery_and_unsafe_paths(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            calls = root / "calls.jsonl"
            fake = root / "codex"
            fake.write_text(
                f"""#!{sys.executable}
import json, sys
if sys.argv[1:] == ["--version"]:
    print("codex-cli {REVISION}")
    sys.exit(0)
with open({str(calls)!r}, "a") as fh:
    fh.write(json.dumps(sys.argv[1:]) + "\\n")
sys.exit(99)
""",
                encoding="utf-8",
            )
            fake.chmod(0o700)
            env = dict(PATH=str(root), HOME=str(root), CODEX_HOME=str(root))
            proj = root / "proj"
            proj.mkdir()
            regular = root / "regular.txt"
            regular.write_text("x", encoding="utf-8")

            caps = json.loads(run_cli(["codex", "bindings"], env=env, cwd=proj).stdout)["result"]
            seven = (
                ("session-start", "hooks.session_start.inject_context", True),
                ("user-prompt-submit", "hooks.user_prompt_submit.inject_context", False),
                ("pre-tool-use", "hooks.pre_tool_use.veto", True),
                ("session-end", "hooks.session_end.observe", True),
                ("pre-compact", "hooks.pre_compact.veto", True),
                ("subagent-start", "hooks.subagent_start.observe", True),
                ("subagent-stop", "hooks.subagent_stop.observe", True),
            )
            for subcmd, binding_id, has_matcher in seven:
                help_res = run_cli(["codex", "--trace", "app-server", "hooks", subcmd, "--help"], env=env, cwd=proj)
                self.assertEqual(help_res.returncode, 0, help_res.stderr)
                self.assertEqual(help_res.stderr, "")
                self.assertIn(f"Usage: harnctl codex app-server hooks {subcmd}", help_res.stdout)
                normalized_help = " ".join(help_res.stdout.split())
                self.assertIn("user-wide", normalized_help)
                self.assertIn("<CODEX_HOME>/config.toml", normalized_help)
                self.assertIn("does NOT scope the hook to this project", normalized_help)
                self.assertIn("without --trust, hook is registered untrusted", normalized_help)
                for flag in ("--codex-home", "--command", "--timeout", "--project", "--expected-version", "--trust"):
                    self.assertIn(flag, help_res.stdout)
                if has_matcher:
                    self.assertIn("--matcher", help_res.stdout)
                else:
                    self.assertNotIn("--matcher", help_res.stdout)

                entry = caps["interfaces"]["app-server"][binding_id]
                self.assertTrue(entry["implemented"])
                self.assertTrue(entry["available"])
                self.assertIn("user-wide", entry["usage"])
                self.assertIn("<CODEX_HOME>/config.toml", entry["usage"])
                self.assertIn("--project", entry["usage"])
                self.assertIn("--trust", entry["usage"])
                inputs = {item["name"]: item for item in entry["contract"]["inputs"]}
                expected_inputs = {"codex-home", "command", "timeout", "project", "expected-version", "trust"}
                if has_matcher:
                    expected_inputs.add("matcher")
                self.assertEqual(set(inputs), expected_inputs)
                self.assertEqual(entry["command"], f"app-server hooks {subcmd}")
                self.assertEqual(caps["commands"][f"app-server hooks {subcmd}"], binding_id)

                for bad in (
                    ["app-server", "hooks", subcmd, "--command", "echo ok"],
                    ["app-server", "hooks", subcmd, "--codex-home", str(root / "missing"), "--command", "echo ok"],
                    ["app-server", "hooks", subcmd, "--codex-home", str(regular), "--command", "echo ok"],
                    ["app-server", "hooks", subcmd, "--codex-home", str(root), "--command", "echo ok", "--project", str(root / "missing_proj")],
                    ["app-server", "hooks", subcmd, "--codex-home", str(root), "--command", "echo ok", "--project", str(regular)],
                    ["app-server", "hooks", subcmd, "--codex-home", f"{root}\n", "--command", "echo ok"],
                    ["app-server", "hooks", subcmd, "--codex-home", str(root), "--command", "echo\nok"],
                    ["app-server", "hooks", subcmd, "--codex-home", str(root), "--command", "echo ok", "--timeout", "0"],
                ):
                    res = run_cli(["codex", *bad], env=env, cwd=proj)
                    self.assertNotEqual(res.returncode, 0, bad)
                    self.assertEqual(res.stdout, "", bad)

            self.assertFalse(calls.exists(), "invalid inputs must fail before spawning codex")


if __name__ == "__main__":
    unittest.main()
