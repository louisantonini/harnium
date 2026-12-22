"""Verify Codex SessionStart and UserPromptSubmit context-injection hook registration and delivery."""

MEMBERS = ['hooks.session_start.inject_context', 'hooks.user_prompt_submit.inject_context']

from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
from verification.fixtures.codex.codex_hook_fixture import LocalResponses, AppServerClient, run_cli, read_jsonl, hook_notifications
import subprocess
import sys
import tempfile
import threading

REVISION = os.environ["HARNCTL_TARGET_REVISION"]

sys.dont_write_bytecode = True

EXPECTED_VERSION = f"codex-cli {REVISION}"


def write_hook_scripts(codex_home, project):
    ss_log = codex_home / "session-start.jsonl"
    ups_log = codex_home / "user-prompt-submit.jsonl"
    untrusted_log = codex_home / "untrusted-prompt.jsonl"

    ss_hook = codex_home / "session-start-context.py"
    ups_hook = codex_home / "user-prompt-context.py"
    untrusted_hook = codex_home / "untrusted-prompt-context.py"

    ss_hook.write_text(
        f"""#!/usr/bin/env python3
import json
from pathlib import Path
import sys

event = json.load(sys.stdin)
assert event["hook_event_name"] == "SessionStart", event
assert event["source"] == "startup", event
assert Path(event["cwd"]).resolve() == Path({json.dumps(str(project))}).resolve(), event
with Path({json.dumps(str(ss_log))}).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(event) + "\\n")
print(json.dumps({{
    "hookSpecificOutput": {{
        "hookEventName": "SessionStart",
        "additionalContext": "session-start-injected-context",
    }}
}}))
""",
        encoding="utf-8",
    )
    ss_hook.chmod(0o700)

    ups_hook.write_text(
        f"""#!/usr/bin/env python3
import json
from pathlib import Path
import sys

event = json.load(sys.stdin)
assert event["hook_event_name"] == "UserPromptSubmit", event
assert Path(event["cwd"]).resolve() == Path({json.dumps(str(project))}).resolve(), event
with Path({json.dumps(str(ups_log))}).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(event) + "\\n")
print(json.dumps({{
    "hookSpecificOutput": {{
        "hookEventName": "UserPromptSubmit",
        "additionalContext": "user-prompt-injected-context",
    }}
}}))
""",
        encoding="utf-8",
    )
    ups_hook.chmod(0o700)

    untrusted_hook.write_text(
        f"""#!/usr/bin/env python3
import json
from pathlib import Path
import sys

event = json.load(sys.stdin)
with Path({json.dumps(str(untrusted_log))}).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(event) + "\\n")
print(json.dumps({{
    "hookSpecificOutput": {{
        "hookEventName": "UserPromptSubmit",
        "additionalContext": "untrusted-prompt-marker",
    }}
}}))
""",
        encoding="utf-8",
    )
    untrusted_hook.chmod(0o700)

    return ss_hook, ups_hook, untrusted_hook, ss_log, ups_log, untrusted_log


def check(binary, trace_path, root, server):
    home = root / "home"
    codex_home = root / "codex_home"
    tmpdir = root / "tmp"
    project = root / "project"
    for path in (home, codex_home, tmpdir, project):
        path.mkdir()

    env = {
        "PATH": os.environ["PATH"],
        "HOME": str(home),
        "TMPDIR": str(tmpdir),
        "CODEX_HOME": str(codex_home),
    }
    trace_file = trace_path if trace_path is not None else root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)
    trace_flag = f"--trace={trace_file}"

    version = subprocess.run(
        ["codex", "--version"],
        cwd=project,
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        timeout=10,
        check=True,
    ).stdout.strip()
    assert version == EXPECTED_VERSION, f"Expected {EXPECTED_VERSION}, got {version!r}"

    # Seed isolated offline config with local mock provider AND a preexisting hook to verify
    # harnctl preserves preexisting hooks and unrelated config keys.
    preexisting_cmd = json.dumps(f"{sys.executable} -c 'pass'")
    (codex_home / "config.toml").write_text(
        f"""model = "mock-model"
model_provider = "mock_provider"
approval_policy = "never"
sandbox_mode = "read-only"
check_for_update_on_startup = false

[analytics]
enabled = false

[feedback]
enabled = false

[model_providers.mock_provider]
name = "Local mock responses provider"
base_url = "http://127.0.0.1:{server.server_port}/v1"
wire_api = "responses"
supports_websockets = false
request_max_retries = 0
stream_max_retries = 0

[[hooks.SessionStart]]
matcher = "^resume$"

[[hooks.SessionStart.hooks]]
type = "command"
command = {preexisting_cmd}
timeout = 5
""",
        encoding="utf-8",
    )

    # 1. Verify rejected inputs fail closed before touching config (including missing --codex-home).
    bad_cases = [
        ["codex", "app-server", "hooks", "session-start", "--command", "echo ok", "--project", str(project)],
        ["codex", "app-server", "hooks", "session-start", "--codex-home", str(root / "missing-home"), "--command", "echo ok", "--project", str(project)],
        ["codex", "app-server", "hooks", "session-start", "--codex-home", str(codex_home), "--command", "   ", "--project", str(project)],
        ["codex", "app-server", "hooks", "session-start", "--codex-home", str(codex_home), "--command", "echo ok", "--timeout", "0", "--project", str(project)],
        ["codex", "app-server", "hooks", "session-start", "--codex-home", str(codex_home), "--command", "echo ok", "--project", str(root / "missing")],
        ["codex", "app-server", "hooks", "user-prompt-submit", "--codex-home", str(codex_home), "--command", "", "--project", str(project)],
        ["codex", "app-server", "hooks", "user-prompt-submit", "--codex-home", str(codex_home), "--command", "echo ok", "--matcher", "^startup$", "--project", str(project)],
        ["codex", "app-server", "hooks", "session-start", "--codex-home", str(codex_home), "--command", "echo ok", "--expected-version", "stale-version-token", "--project", str(project)],
    ]
    for bad in bad_cases:
        res = run_cli(binary, bad, env=env, cwd=project)
        assert res.returncode != 0, f"Expected failure for {bad}, got rc=0: {res.stdout}"

    ss_hook, ups_hook, untrusted_hook, ss_log, ups_log, untrusted_log = write_hook_scripts(codex_home, project)
    ss_cmd = f"{sys.executable} {ss_hook}"
    ups_cmd = f"{sys.executable} {ups_hook}"
    untrusted_cmd = f"{sys.executable} {untrusted_hook}"
    config_path = (codex_home / "config.toml").resolve()

    # 2. Register SessionStart hook with explicit opt-in --trust via harnctl.
    ss_cli = run_cli(
        binary,
        [
            "codex",
            trace_flag,
            "app-server",
            "hooks",
            "session-start",
            "--codex-home",
            str(codex_home),
            "--command",
            ss_cmd,
            "--matcher",
            "^startup$",
            "--timeout",
            "10",
            "--project",
            str(project),
            "--trust",
        ],
        env=env,
        cwd=project,
    )
    assert ss_cli.returncode == 0, f"session-start failed:\nstdout={ss_cli.stdout}\nstderr={ss_cli.stderr}"
    ss_payload = json.loads(ss_cli.stdout)
    assert ss_payload["meta"] == {
        "harness": "codex",
        "namespace": "app-server", "binding": "hooks.session_start.inject_context",
        "implementation": "app-server",
        "outcome": "confirmed",
    }, ss_payload
    ss_res = ss_payload["result"]
    assert ss_res["event"] == "SessionStart", ss_res
    assert ss_res["command"] == ss_cmd, ss_res
    assert ss_res["matcher"] == "^startup$", ss_res
    assert ss_res["timeoutSec"] == 10, ss_res
    assert Path(ss_res["sourcePath"]).resolve() == config_path, ss_res
    assert ss_res["enabled"] is True, ss_res
    assert ss_res["trustStatus"] == "trusted", ss_res
    assert ss_res["key"] and ss_res["currentHash"] and ss_res["configVersion"], ss_res

    # Verify preexisting SessionStart hook and unrelated config keys were preserved.
    config_text = config_path.read_text(encoding="utf-8")
    assert "^resume$" in config_text, config_text
    assert 'model_provider = "mock_provider"' in config_text, config_text

    # 3. Register UserPromptSubmit hook with explicit opt-in --trust and matching --expected-version.
    ups_cli = run_cli(
        binary,
        [
            "codex",
            trace_flag,
            "app-server",
            "hooks",
            "user-prompt-submit",
            "--codex-home",
            str(codex_home),
            "--command",
            ups_cmd,
            "--timeout",
            "10",
            "--project",
            str(project),
            "--expected-version",
            ss_res["configVersion"],
            "--trust",
        ],
        env=env,
        cwd=project,
    )
    assert ups_cli.returncode == 0, f"user-prompt-submit failed:\nstdout={ups_cli.stdout}\nstderr={ups_cli.stderr}"
    ups_payload = json.loads(ups_cli.stdout)
    assert ups_payload["meta"] == {
        "harness": "codex",
        "namespace": "app-server", "binding": "hooks.user_prompt_submit.inject_context",
        "implementation": "app-server",
        "outcome": "confirmed",
    }, ups_payload
    ups_res = ups_payload["result"]
    assert ups_res["event"] == "UserPromptSubmit", ups_res
    assert ups_res["command"] == ups_cmd, ups_res
    assert ups_res["matcher"] is None, ups_res
    assert ups_res["timeoutSec"] == 10, ups_res
    assert Path(ups_res["sourcePath"]).resolve() == config_path, ups_res
    assert ups_res["enabled"] is True, ups_res
    assert ups_res["trustStatus"] == "trusted", ups_res
    assert ups_res["key"] and ups_res["currentHash"], ups_res

    # Verify reusing the now-stale version from step 2 is rejected.
    stale_cli = run_cli(
        binary,
        [
            "codex",
            "app-server",
            "hooks",
            "user-prompt-submit",
            "--codex-home",
            str(codex_home),
            "--command",
            untrusted_cmd,
            "--project",
            str(project),
            "--expected-version",
            ss_res["configVersion"],
        ],
        env=env,
        cwd=project,
    )
    assert stale_cli.returncode != 0, f"Expected stale version rejection, got rc=0: {stale_cli.stdout}"

    # 4. Register a UserPromptSubmit hook WITHOUT --trust (default): must stay untrusted and
    #    preserve previously registered hooks.
    untrusted_cli = run_cli(
        binary,
        [
            "codex",
            "app-server",
            "hooks",
            "user-prompt-submit",
            "--codex-home",
            str(codex_home),
            "--command",
            untrusted_cmd,
            "--project",
            str(project),
        ],
        env=env,
        cwd=project,
    )
    assert untrusted_cli.returncode == 0, f"default untrusted register failed:\n{untrusted_cli.stderr}"
    untrusted_res = json.loads(untrusted_cli.stdout)["result"]
    assert untrusted_res["trustStatus"] == "untrusted", untrusted_res
    assert untrusted_res["key"] != ups_res["key"], (untrusted_res, ups_res)

    # 5. Start real isolated Codex app-server WITHOUT bypass_hook_trust and verify
    #    both trusted hooks fire and deliver additionalContext to the local mock Responses endpoint,
    #    while the untrusted hook does NOT run.
    proc = subprocess.Popen(
        ["codex", "app-server", "--listen", "stdio://", "--strict-config"],
        cwd=project,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        bufsize=1,
    )
    client = AppServerClient(proc)
    try:
        init_res, _ = client.request(
            "initialize",
            {
                "clientInfo": {"name": "harnctl-codex-hooks-context-test", "version": "0.1.0"},
                "capabilities": None,
            },
        )
        assert isinstance(init_res, dict) and init_res, init_res
        client.notify("initialized")

        thread_res, thread_notes = client.request(
            "thread/start",
            {
                "model": "mock-model",
                "modelProvider": "mock_provider",
                "cwd": str(project),
                "approvalPolicy": "never",
                "sandbox": "read-only",
            },
        )
        thread_id = thread_res["thread"]["id"]
        assert thread_id, thread_res

        # Turn 1: both SessionStart and UserPromptSubmit trusted hooks inject context into model input.
        turn1_res, turn1_notes = client.request(
            "turn/start",
            {
                "threadId": thread_id,
                "input": [{"type": "text", "text": "turn-one-probe"}],
            },
        )
        turn1_id = turn1_res["turn"]["id"]
        turn1_events = client.read_until(
            lambda m: m.get("method") == "turn/completed"
            and m.get("params", {}).get("turn", {}).get("id") == turn1_id,
            initial=thread_notes + turn1_notes,
        )

        ss_completed = hook_notifications(turn1_events, "hook/completed", "sessionStart")
        assert len(ss_completed) == 1, ss_completed
        assert ss_completed[0]["run"]["status"] == "completed", ss_completed[0]
        assert any(
            e.get("kind") == "context" and e.get("text") == "session-start-injected-context"
            for e in ss_completed[0]["run"].get("entries", [])
        ), ss_completed[0]

        ups_completed = hook_notifications(turn1_events, "hook/completed", "userPromptSubmit")
        assert len(ups_completed) == 1, ups_completed
        assert ups_completed[0]["run"]["status"] == "completed", ups_completed[0]
        assert any(
            e.get("kind") == "context" and e.get("text") == "user-prompt-injected-context"
            for e in ups_completed[0]["run"].get("entries", [])
        ), ups_completed[0]

        with server.lock:
            turn1_requests = list(server.requests)
            server.requests.clear()
        assert len(turn1_requests) == 1, turn1_requests
        turn1_blob = json.dumps(turn1_requests[0])
        assert "turn-one-probe" in turn1_blob, turn1_requests[0]
        assert "session-start-injected-context" in turn1_blob, turn1_requests[0]
        assert "user-prompt-injected-context" in turn1_blob, turn1_requests[0]
        assert "untrusted-prompt-marker" not in turn1_blob, turn1_requests[0]

        # Turn 2: SessionStart does not re-run; UserPromptSubmit injects context again.
        turn2_res, turn2_notes = client.request(
            "turn/start",
            {
                "threadId": thread_id,
                "input": [{"type": "text", "text": "turn-two-probe"}],
            },
        )
        turn2_id = turn2_res["turn"]["id"]
        turn2_events = client.read_until(
            lambda m: m.get("method") == "turn/completed"
            and m.get("params", {}).get("turn", {}).get("id") == turn2_id,
            initial=turn2_notes,
        )
        assert not hook_notifications(turn2_events, "hook/completed", "sessionStart"), turn2_events
        ups2_completed = hook_notifications(turn2_events, "hook/completed", "userPromptSubmit")
        assert len(ups2_completed) == 1, ups2_completed

        with server.lock:
            turn2_requests = list(server.requests)
            server.requests.clear()
        assert len(turn2_requests) == 1, turn2_requests
        turn2_blob = json.dumps(turn2_requests[0])
        assert "turn-two-probe" in turn2_blob, turn2_requests[0]
        assert "user-prompt-injected-context" in turn2_blob, turn2_requests[0]
        assert "untrusted-prompt-marker" not in turn2_blob, turn2_requests[0]

        assert len(read_jsonl(ss_log)) == 1, read_jsonl(ss_log)
        assert len(read_jsonl(ups_log)) == 2, read_jsonl(ups_log)
        assert read_jsonl(untrusted_log) == [], "Untrusted hook executed!"
        assert not server.unexpected, f"Unexpected HTTP requests: {server.unexpected}"

        client.close()
    except Exception:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)
        raise

    print(
        f"{EXPECTED_VERSION} verified harnctl SessionStart and UserPromptSubmit context injection "
        "registration, trust approval, readback, and model-input delivery."
    )


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve(strict=True)
    trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), LocalResponses) as server:
        server.lock = threading.Lock()
        server.requests = []
        server.unexpected = []
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(binary, trace_arg, Path(tmp).resolve(), server)
        finally:
            server.shutdown()
