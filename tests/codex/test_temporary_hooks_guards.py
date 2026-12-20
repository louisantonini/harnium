"""Software guard tests for temporary Codex hooks using stand-in Codex executables only."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
BINARY = Path(os.environ.get("HARNCTL_BIN", ROOT / "target/debug/harnctl")).resolve()
REVISION = json.loads((ROOT / "inventory/codex/target.json").read_text(encoding="utf-8"))["revision"]


def run_cli(args, *, env, cwd):
    return subprocess.run(
        [BINARY, *args],
        env=env,
        cwd=cwd,
        stdin=subprocess.DEVNULL,
        timeout=20,
        capture_output=True,
        text=True,
    )


def write_mock_codex(work: Path, calls: Path, *, source_override: str = "sessionFlags") -> Path:
    fake = work / "codex"
    fake.write_text(
        f"""#!{sys.executable}
import json, sys
if sys.argv[1:] == ["--version"]:
    print("codex-cli {REVISION}")
    sys.exit(0)
with open({str(calls)!r}, "a", encoding="utf-8") as fh:
    fh.write(json.dumps(sys.argv[1:]) + "\\n")

if "app-server" in sys.argv and "--listen" in sys.argv:
    # Extract command strings from -c hooks.* overrides to synthesize matching hooks/list items.
    hooks_entries = []
    args = sys.argv[1:]
    i = 0
    while i < len(args):
        val = None
        if args[i] in ("-c", "--config") and i + 1 < len(args):
            val = args[i + 1]
            i += 2
        else:
            i += 1
        if not val or not val.startswith("hooks.") or "=" not in val:
            continue
        lhs, rhs = val.split("=", 1)
        event_toml = lhs.split(".", 1)[1]
        if event_toml == "SessionStart":
            ev_proto = "sessionStart"
            key_ev = "session_start"
        elif event_toml == "UserPromptSubmit":
            ev_proto = "userPromptSubmit"
            key_ev = "user_prompt_submit"
        else:
            continue
        import tomllib as _tomllib
        parsed = _tomllib.loads(f"val = {{rhs}}")["val"]
        for idx, group in enumerate(parsed):
            for h_idx, h in enumerate(group.get("hooks", [])):
                hooks_entries.append({{
                    "eventName": ev_proto,
                    "key": f"/<session-flags>/config.toml:{{key_ev}}:{{idx}}:{{h_idx}}",
                    "command": h["command"],
                    "handlerType": "command",
                    "source": {source_override!r},
                    "sourcePath": "/<session-flags>/config.toml",
                    "displayOrder": idx,
                    "enabled": True,
                    "trustStatus": "untrusted",
                    "currentHash": f"sha256:mock-{{key_ev}}-{{idx}}-{{h_idx}}",
                }})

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
                    "platformOs": "macos",
                }},
            }}), flush=True)
        elif method == "initialized":
            continue
        elif method == "hooks/list":
            cwds = (msg.get("params") or {{}}).get("cwds") or [{str(work)!r}]
            print(json.dumps({{
                "id": msg["id"],
                "result": {{"data": [{{"cwd": cwds[0], "hooks": hooks_entries}}]}},
            }}), flush=True)
        else:
            sys.exit(97)
    sys.exit(0)

if sys.argv[1:3] == ["exec", "--json"]:
    print(json.dumps({{"type": "thread.started", "thread_id": "mock-thread-1"}}))
    print(json.dumps({{"type": "turn.started"}}))
    print(json.dumps({{
        "type": "item.completed",
        "item": {{"id": "msg-1", "type": "agent_message", "text": "mock-exec-ok"}},
    }}))
    print(json.dumps({{
        "type": "turn.completed",
        "usage": {{"input_tokens": 1, "cached_input_tokens": 0, "cache_write_input_tokens": 0, "output_tokens": 1, "reasoning_output_tokens": 0}},
    }}))
    sys.exit(0)

print(json.dumps(sys.argv[1:]))
sys.exit(42)
""",
        encoding="utf-8",
    )
    fake.chmod(0o700)
    return fake


class TemporaryHooksGuards(unittest.TestCase):
    def test_malformed_inputs_rejected_before_spawning_codex(self):
        with tempfile.TemporaryDirectory(prefix="harnctl-cx-thooks-bad-") as tmp:
            work = Path(tmp).resolve()
            proj = work / "proj"
            proj.mkdir()
            calls = work / "calls.jsonl"
            write_mock_codex(work, calls)
            env = dict(PATH=str(work), HOME=str(work), CODEX_HOME=str(work))

            bad_cases = [
                # cli exec rejections
                ["codex", "cli", "exec", "--trust-hooks", "hi"],
                ["codex", "cli", "exec", "--on", "Bogus", "echo ok", "hi"],
                ["codex", "cli", "exec", "--on", "session_start", "echo ok", "hi"],
                ["codex", "cli", "exec", "--on", "PreToolUse", "echo ok", "hi"],
                ["codex", "cli", "exec", "--on", "SessionStart", "", "hi"],
                ["codex", "cli", "exec", "--on", "UserPromptSubmit", "   ", "hi"],
                ["codex", "cli", "exec", "--on", "SessionStart", "echo\nbad", "hi"],
                # cli launch rejections
                ["codex", "cli", "launch", "--trust-hooks"],
                ["codex", "cli", "launch", "--on", "Bogus", "echo ok"],
                ["codex", "cli", "launch", "--on", "sessionStart", "echo ok"],
                ["codex", "cli", "launch", "--on", "SessionStart", ""],
                ["codex", "cli", "launch", "--on", "SessionStart", "   "],
                ["codex", "cli", "launch", "--on", "SessionStart", "echo\nbad"],
                ["codex", "cli", "launch", "--on", "SessionStart", "echo ok", "--", "--dangerously-bypass-hook-trust"],
                ["codex", "cli", "launch", "--on", "SessionStart", "echo ok", "--", "-c", "bypass_hook_trust=true"],
                ["codex", "cli", "launch", "--on", "SessionStart", "echo ok", "--", "--config=bypass_hook_trust=true"],
                ["codex", "cli", "launch", "--on", "SessionStart", "echo ok", "--", "-c", "hooks.SessionStart=[]"],
                ["codex", "cli", "launch", "--on", "SessionStart", "echo ok", "--", "--cloud"],
                ["codex", "cli", "launch", "--on", "SessionStart", "echo ok", "--", "--env", "env_1"],
                ["codex", "cli", "launch", "--on", "SessionStart", "echo ok", "--", "--remote", "ws://127.0.0.1:1"],
                ["codex", "cli", "launch", "--on", "SessionStart", "echo ok", "--", "--remote-auth-token-env", "TOK"],
                # app-server session start rejections
                ["codex", "app-server", "session", "start", "--socket", str(work / "missing.sock")],
                ["codex", "app-server", "session", "start", "--project", str(proj)],
                ["codex", "app-server", "session", "start", "--socket", str(work / "missing.sock"), "--project", str(work / "missing-proj")],
                ["codex", "app-server", "session", "start", "--socket", str(work / "missing.sock"), "--project", str(proj), "--trust-hooks"],
                ["codex", "app-server", "session", "start", "--socket", str(work / "missing.sock"), "--project", str(proj), "--on", "BadEvent", "echo ok"],
                ["codex", "app-server", "session", "start", "--socket", str(work / "missing.sock"), "--project", str(proj), "--on", "SessionStart", ""],
                ["codex", "app-server", "session", "start", "--socket", str(work / "missing.sock"), "--project", str(proj), "--model", "bad model"],
            ]
            for bad in bad_cases:
                res = run_cli(bad, env=env, cwd=proj)
                self.assertNotEqual(res.returncode, 0, (bad, res.stdout, res.stderr))
                self.assertEqual(res.stdout, "", (bad, res.stdout, res.stderr))
            self.assertFalse(calls.exists(), "invalid args must fail before invoking codex")

    def test_untrusted_vs_trusted_argv_and_fail_closed_on_wrong_source(self):
        with tempfile.TemporaryDirectory(prefix="harnctl-cx-thooks-argv-") as tmp:
            work = Path(tmp).resolve()
            proj = work / "proj"
            proj.mkdir()
            calls = work / "calls.jsonl"
            write_mock_codex(work, calls)
            env = dict(PATH=str(work), HOME=str(work), CODEX_HOME=str(work))

            # Untrusted launch must never emit hooks.state or bypass_hook_trust.
            res_u = run_cli(
                ["codex", "cli", "launch", "--on", "SessionStart", "echo hi", "--", "--no-daemon"],
                env=env,
                cwd=proj,
            )
            self.assertEqual(res_u.returncode, 42, res_u.stderr)
            argv_u = json.loads(res_u.stdout)
            joined_u = " ".join(argv_u)
            self.assertIn("hooks.SessionStart", joined_u)
            self.assertNotIn("hooks.state", joined_u)
            self.assertNotIn("bypass_hook_trust", joined_u)

            # Trusted launch queries dry app-server and emits hooks.state without bypass_hook_trust.
            calls.unlink()
            res_t = run_cli(
                [
                    "codex",
                    "cli",
                    "launch",
                    "--on",
                    "SessionStart",
                    "echo ss",
                    "--on",
                    "UserPromptSubmit",
                    "echo ups",
                    "--trust-hooks",
                    "--",
                    "--no-daemon",
                ],
                env=env,
                cwd=proj,
            )
            self.assertEqual(res_t.returncode, 42, res_t.stderr)
            argv_t = json.loads(res_t.stdout)
            joined_t = " ".join(argv_t)
            self.assertIn("hooks.SessionStart", joined_t)
            self.assertIn("hooks.UserPromptSubmit", joined_t)
            self.assertIn("hooks.state=", joined_t)
            self.assertIn("sha256:mock-session_start-0-0", joined_t)
            self.assertIn("sha256:mock-user_prompt_submit-0-0", joined_t)
            self.assertNotIn("bypass_hook_trust", joined_t)

            # Fail closed if dry hooks/list reports non-sessionFlags source.
            write_mock_codex(work, calls, source_override="user")
            bad_src = run_cli(
                ["codex", "cli", "exec", "--on", "SessionStart", "echo ss", "--trust-hooks", "hi"],
                env=env,
                cwd=proj,
            )
            self.assertNotEqual(bad_src.returncode, 0)
            self.assertEqual(bad_src.stdout, "")


if __name__ == "__main__":
    unittest.main()
