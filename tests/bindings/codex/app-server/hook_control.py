"""Verify Codex PreToolUse veto and SessionEnd observation hook registration and runtime behavior."""

MEMBERS = ['hooks.pre_tool_use.veto', 'hooks.session_end.observe']

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
from codex_hook_fixture import AppServerClient, run_cli, read_jsonl, hook_notifications
import subprocess
import sys
import tempfile
import threading

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import codex_fixture as fx_mod

REVISION = os.environ["HARNCTL_TARGET_REVISION"]

EXPECTED_VERSION = f"codex-cli {REVISION}"


def exec_command_events(call_id: str, cmd: str, workdir: str, response_id: str):
    args = json.dumps({"cmd": cmd, "workdir": workdir, "yield_time_ms": 1000})
    return [
        fx_mod.ev_response_created(response_id),
        fx_mod.ev_function_call(call_id, "exec_command", args),
        fx_mod.ev_completed(response_id, input_tokens=10, output_tokens=5),
    ]


class ScriptedResponsesServer:
    def __init__(self, plan):
        self._plan = list(plan)
        self._lock = threading.Lock()
        self.requests = []
        self.unexpected = []
        self._httpd = None
        self._thread = None

    @property
    def port(self):
        return self._httpd.server_port

    @property
    def url(self):
        return f"http://127.0.0.1:{self.port}"

    @property
    def base_url(self):
        return f"{self.url}/v1"

    def __enter__(self):
        server = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def do_POST(self):
                if self.path not in ("/v1/responses", "/responses"):
                    with server._lock:
                        server.unexpected.append((self.command, self.path))
                    self.send_response(404)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return

                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length) if length else b"{}"
                body = json.loads(raw.decode("utf-8"))
                with server._lock:
                    server.requests.append(body)
                    events = server._plan.pop(0) if server._plan else fx_mod.text_response("fallback-ok")

                payload = fx_mod.encode_sse(events)
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Cache-Control", "no-cache")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)
                self.wfile.flush()

        self._httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._httpd.serve_forever, daemon=True)
        self._thread.start()
        return self

    def __exit__(self, exc_type, exc, tb):
        if self._httpd is not None:
            self._httpd.shutdown()
            self._httpd.server_close()
        if self._thread is not None:
            self._thread.join(timeout=5)


def write_hook_scripts(codex_home, project):
    ptu_log = codex_home / "pre-tool-use.jsonl"
    untrusted_ptu_log = codex_home / "untrusted-pre-tool-use.jsonl"
    se_log = codex_home / "session-end.jsonl"
    se_clear_log = codex_home / "session-end-clear.jsonl"
    untrusted_se_log = codex_home / "untrusted-session-end.jsonl"

    ptu_hook = codex_home / "pre-tool-use-veto.py"
    untrusted_ptu_hook = codex_home / "untrusted-pre-tool-use.py"
    se_hook = codex_home / "session-end-observe.py"
    se_clear_hook = codex_home / "session-end-clear.py"
    untrusted_se_hook = codex_home / "untrusted-session-end.py"

    ptu_hook.write_text(
        f"""#!/usr/bin/env python3
import json
from pathlib import Path
import sys

event = json.load(sys.stdin)
assert event["hook_event_name"] == "PreToolUse", event
assert event["tool_name"] == "Bash", event
assert Path(event["cwd"]).resolve() == Path({json.dumps(str(project))}).resolve(), event
with Path({json.dumps(str(ptu_log))}).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(event) + "\\n")
command = event.get("tool_input", {{}}).get("command", "")
if "vetoed-marker.txt" in command:
    print(json.dumps({{
        "hookSpecificOutput": {{
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": "fixture-tool-veto",
        }}
    }}))
""",
        encoding="utf-8",
    )
    ptu_hook.chmod(0o700)

    untrusted_ptu_hook.write_text(
        f"""#!/usr/bin/env python3
import json
from pathlib import Path
import sys

event = json.load(sys.stdin)
with Path({json.dumps(str(untrusted_ptu_log))}).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(event) + "\\n")
""",
        encoding="utf-8",
    )
    untrusted_ptu_hook.chmod(0o700)

    se_hook.write_text(
        f"""#!/usr/bin/env python3
import json
from pathlib import Path
import sys

event = json.load(sys.stdin)
assert event["hook_event_name"] == "SessionEnd", event
assert event["reason"] == "other", event
assert Path(event["cwd"]).resolve() == Path({json.dumps(str(project))}).resolve(), event
with Path({json.dumps(str(se_log))}).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(event) + "\\n")
""",
        encoding="utf-8",
    )
    se_hook.chmod(0o700)

    se_clear_hook.write_text(
        f"""#!/usr/bin/env python3
import json
from pathlib import Path
import sys

event = json.load(sys.stdin)
with Path({json.dumps(str(se_clear_log))}).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(event) + "\\n")
""",
        encoding="utf-8",
    )
    se_clear_hook.chmod(0o700)

    untrusted_se_hook.write_text(
        f"""#!/usr/bin/env python3
import json
from pathlib import Path
import sys

event = json.load(sys.stdin)
with Path({json.dumps(str(untrusted_se_log))}).open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(event) + "\\n")
""",
        encoding="utf-8",
    )
    untrusted_se_hook.chmod(0o700)

    return (
        ptu_hook,
        untrusted_ptu_hook,
        se_hook,
        se_clear_hook,
        untrusted_se_hook,
        ptu_log,
        untrusted_ptu_log,
        se_log,
        se_clear_log,
        untrusted_se_log,
    )


def check(binary, trace_path, root):
    home = root / "home"
    codex_home = root / "codex_home"
    tmpdir = root / "tmp"
    project = root / "project"
    for path in (home, codex_home, tmpdir, project):
        path.mkdir(mode=0o700)

    env = {
        "PATH": os.environ["PATH"],
        "HOME": str(home),
        "TMPDIR": str(tmpdir),
        "CODEX_HOME": str(codex_home),
        "CODEX_SQLITE_HOME": str(codex_home),
        "HTTP_PROXY": "http://127.0.0.1:1",
        "HTTPS_PROXY": "http://127.0.0.1:1",
        "ALL_PROXY": "http://127.0.0.1:1",
        "NO_PROXY": "127.0.0.1,localhost",
        "http_proxy": "http://127.0.0.1:1",
        "https_proxy": "http://127.0.0.1:1",
        "all_proxy": "http://127.0.0.1:1",
        "no_proxy": "127.0.0.1,localhost",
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

    vetoed_marker = project / "vetoed-marker.txt"
    allowed_marker = project / "allowed-marker.txt"
    veto_cmd = f"touch {vetoed_marker}"
    allow_cmd = f"touch {allowed_marker}"

    plan = [
        exec_command_events("call_veto_1", veto_cmd, str(project), "resp_veto_1a"),
        fx_mod.text_response("veto-observed", response_id="resp_veto_1b", item_id="msg_veto_1b"),
        exec_command_events("call_allow_1", allow_cmd, str(project), "resp_allow_2a"),
        fx_mod.text_response("allow-observed", response_id="resp_allow_2b", item_id="msg_allow_2b"),
    ]

    with ScriptedResponsesServer(plan) as server:
        preexisting_cmd = json.dumps(f"{sys.executable} -c 'pass'")
        (codex_home / "config.toml").write_text(
            f"""model = "{fx_mod.DEFAULT_MODEL}"
model_provider = "local_mock"
approval_policy = "never"
sandbox_mode = "workspace-write"
check_for_update_on_startup = false
cli_auth_credentials_store = "ephemeral"
chatgpt_base_url = "{server.url}/backend-api"

[features]
plugins = false

[analytics]
enabled = false

[feedback]
enabled = false

[otel]
exporter = "none"
trace_exporter = "none"
metrics_exporter = "none"

[model_providers.local_mock]
name = "Local Fake Responses"
base_url = "{server.base_url}"
wire_api = "responses"
requires_openai_auth = false
supports_websockets = false
request_max_retries = 0
stream_max_retries = 0

[projects."{project}"]
trust_level = "trusted"

[[hooks.SessionStart]]
matcher = "^resume$"

[[hooks.SessionStart.hooks]]
type = "command"
command = {preexisting_cmd}
timeout = 5
""",
            encoding="utf-8",
        )

        # 1. Rejected inputs fail closed before modifying config.
        bad_cases = [
            ["codex", "app-server", "hooks", "pre-tool-use", "--command", "echo ok", "--project", str(project)],
            ["codex", "app-server", "hooks", "pre-tool-use", "--codex-home", str(root / "missing-home"), "--command", "echo ok", "--project", str(project)],
            ["codex", "app-server", "hooks", "pre-tool-use", "--codex-home", str(codex_home), "--command", "   ", "--project", str(project)],
            ["codex", "app-server", "hooks", "pre-tool-use", "--codex-home", str(codex_home), "--command", "echo ok", "--timeout", "0", "--project", str(project)],
            ["codex", "app-server", "hooks", "pre-tool-use", "--codex-home", str(codex_home), "--command", "echo ok", "--timeout", "3601", "--project", str(project)],
            ["codex", "app-server", "hooks", "pre-tool-use", "--codex-home", str(codex_home), "--command", "echo ok", "--expected-version", "stale-token", "--project", str(project)],
            ["codex", "app-server", "hooks", "session-end", "--command", "echo bye", "--project", str(project)],
            ["codex", "app-server", "hooks", "session-end", "--codex-home", str(codex_home), "--command", "", "--project", str(project)],
            ["codex", "app-server", "hooks", "session-end", "--codex-home", str(codex_home), "--command", "echo bye", "--timeout", "0", "--project", str(project)],
            ["codex", "app-server", "hooks", "session-end", "--codex-home", str(codex_home), "--command", "echo bye", "--timeout", "4", "--project", str(project)],
            ["codex", "app-server", "hooks", "session-end", "--codex-home", str(codex_home), "--command", "echo bye", "--expected-version", "stale-token", "--project", str(project)],
        ]
        for bad in bad_cases:
            res = run_cli(binary, bad, env=env, cwd=project)
            assert res.returncode != 0, f"Expected failure for {bad}, got rc=0: {res.stdout}"

        (
            ptu_hook,
            untrusted_ptu_hook,
            se_hook,
            se_clear_hook,
            untrusted_se_hook,
            ptu_log,
            untrusted_ptu_log,
            se_log,
            se_clear_log,
            untrusted_se_log,
        ) = write_hook_scripts(codex_home, project)

        ptu_cmd = f"{sys.executable} {ptu_hook}"
        untrusted_ptu_cmd = f"{sys.executable} {untrusted_ptu_hook}"
        se_cmd = f"{sys.executable} {se_hook}"
        se_clear_cmd = f"{sys.executable} {se_clear_hook}"
        untrusted_se_cmd = f"{sys.executable} {untrusted_se_hook}"
        config_path = (codex_home / "config.toml").resolve()

        # 2. Register trusted PreToolUse veto hook via harnctl.
        ptu_cli = run_cli(
            binary,
            [
                "codex",
                trace_flag,
                "app-server",
                "hooks",
                "pre-tool-use",
                "--codex-home",
                str(codex_home),
                "--command",
                ptu_cmd,
                "--matcher",
                "Bash",
                "--timeout",
                "10",
                "--project",
                str(project),
                "--trust",
            ],
            env=env,
            cwd=project,
        )
        assert ptu_cli.returncode == 0, f"pre-tool-use failed:\nstdout={ptu_cli.stdout}\nstderr={ptu_cli.stderr}"
        ptu_payload = json.loads(ptu_cli.stdout)
        assert ptu_payload["meta"] == {
            "harness": "codex",
            "namespace": "app-server", "binding": "hooks.pre_tool_use.veto",
            "implementation": "app-server",
            "outcome": "confirmed",
        }, ptu_payload
        ptu_res = ptu_payload["result"]
        assert ptu_res["event"] == "PreToolUse", ptu_res
        assert ptu_res["command"] == ptu_cmd, ptu_res
        assert ptu_res["matcher"] == "Bash", ptu_res
        assert ptu_res["timeoutSec"] == 10, ptu_res
        assert Path(ptu_res["sourcePath"]).resolve() == config_path, ptu_res
        assert ptu_res["enabled"] is True, ptu_res
        assert ptu_res["trustStatus"] == "trusted", ptu_res
        assert ptu_res["key"] and ptu_res["currentHash"] and ptu_res["configVersion"], ptu_res

        # Register untrusted PreToolUse hook using --expected-version from step 2.
        untrusted_ptu_cli = run_cli(
            binary,
            [
                "codex",
                "app-server",
                "hooks",
                "pre-tool-use",
                "--codex-home",
                str(codex_home),
                "--command",
                untrusted_ptu_cmd,
                "--matcher",
                "Bash",
                "--project",
                str(project),
                "--expected-version",
                ptu_res["configVersion"],
            ],
            env=env,
            cwd=project,
        )
        assert untrusted_ptu_cli.returncode == 0, untrusted_ptu_cli.stderr
        untrusted_ptu_res = json.loads(untrusted_ptu_cli.stdout)["result"]
        assert untrusted_ptu_res["trustStatus"] == "untrusted", untrusted_ptu_res
        assert untrusted_ptu_res["key"] != ptu_res["key"]

        # Stale --expected-version must be rejected.
        stale_cli = run_cli(
            binary,
            [
                "codex",
                "app-server",
                "hooks",
                "session-end",
                "--codex-home",
                str(codex_home),
                "--command",
                se_cmd,
                "--project",
                str(project),
                "--expected-version",
                ptu_res["configVersion"],
            ],
            env=env,
            cwd=project,
        )
        assert stale_cli.returncode != 0, "Expected stale config version rejection"

        # 3. Register trusted SessionEnd observation hook (default timeout = 1s).
        se_cli = run_cli(
            binary,
            [
                "codex",
                trace_flag,
                "app-server",
                "hooks",
                "session-end",
                "--codex-home",
                str(codex_home),
                "--command",
                se_cmd,
                "--matcher",
                "^other$",
                "--project",
                str(project),
                "--expected-version",
                untrusted_ptu_res["configVersion"],
                "--trust",
            ],
            env=env,
            cwd=project,
        )
        assert se_cli.returncode == 0, f"session-end failed:\nstdout={se_cli.stdout}\nstderr={se_cli.stderr}"
        se_payload = json.loads(se_cli.stdout)
        assert se_payload["meta"] == {
            "harness": "codex",
            "namespace": "app-server", "binding": "hooks.session_end.observe",
            "implementation": "app-server",
            "outcome": "confirmed",
        }, se_payload
        se_res = se_payload["result"]
        assert se_res["event"] == "SessionEnd", se_res
        assert se_res["command"] == se_cmd, se_res
        assert se_res["matcher"] == "^other$", se_res
        assert se_res["timeoutSec"] == 1, se_res
        assert Path(se_res["sourcePath"]).resolve() == config_path, se_res
        assert se_res["enabled"] is True, se_res
        assert se_res["trustStatus"] == "trusted", se_res

        # Register non-matching trusted SessionEnd hook (^clear$, max timeout 3s) and untrusted SessionEnd hook.
        se_clear_cli = run_cli(
            binary,
            [
                "codex",
                "app-server",
                "hooks",
                "session-end",
                "--codex-home",
                str(codex_home),
                "--command",
                se_clear_cmd,
                "--matcher",
                "^clear$",
                "--timeout",
                "3",
                "--project",
                str(project),
                "--trust",
            ],
            env=env,
            cwd=project,
        )
        assert se_clear_cli.returncode == 0, se_clear_cli.stderr
        assert json.loads(se_clear_cli.stdout)["result"]["timeoutSec"] == 3

        untrusted_se_cli = run_cli(
            binary,
            [
                "codex",
                "app-server",
                "hooks",
                "session-end",
                "--codex-home",
                str(codex_home),
                "--command",
                untrusted_se_cmd,
                "--project",
                str(project),
            ],
            env=env,
            cwd=project,
        )
        assert untrusted_se_cli.returncode == 0, untrusted_se_cli.stderr
        assert json.loads(untrusted_se_cli.stdout)["result"]["trustStatus"] == "untrusted"

        # Verify preexisting hook and unrelated config keys were preserved.
        config_text = config_path.read_text(encoding="utf-8")
        assert "^resume$" in config_text, config_text
        assert 'model_provider = "local_mock"' in config_text, config_text

        # 4. Run real isolated Codex app-server WITHOUT bypass_hook_trust.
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
                    "clientInfo": {"name": "harnctl-codex-hook-control-test", "version": "0.1.0"},
                    "capabilities": None,
                },
            )
            assert isinstance(init_res, dict) and init_res, init_res
            client.notify("initialized")

            thread_res, thread_notes = client.request(
                "thread/start",
                {
                    "model": fx_mod.DEFAULT_MODEL,
                    "modelProvider": "local_mock",
                    "cwd": str(project),
                    "approvalPolicy": "never",
                    "sandbox": "workspace-write",
                },
            )
            thread_id = thread_res["thread"]["id"]
            assert thread_id, thread_res

            # Turn 1: PreToolUse vetoes exec_command before tool execution.
            turn1_res, turn1_notes = client.request(
                "turn/start",
                {
                    "threadId": thread_id,
                    "input": [{"type": "text", "text": "run vetoed command"}],
                },
            )
            turn1_id = turn1_res["turn"]["id"]
            turn1_events = client.read_until(
                lambda m: m.get("method") == "turn/completed"
                and m.get("params", {}).get("turn", {}).get("id") == turn1_id,
                initial=thread_notes + turn1_notes,
            )
            assert turn1_events[-1]["params"]["turn"]["status"] == "completed", turn1_events[-1]

            ptu_started_1 = hook_notifications(turn1_events, "hook/started", "preToolUse")
            ptu_completed_1 = hook_notifications(turn1_events, "hook/completed", "preToolUse")
            assert len(ptu_started_1) == 1 and len(ptu_completed_1) == 1, (ptu_started_1, ptu_completed_1)
            assert ptu_completed_1[0]["run"]["status"] == "blocked", ptu_completed_1[0]
            assert any(
                e.get("kind") == "feedback" and "fixture-tool-veto" in e.get("text", "")
                for e in ptu_completed_1[0]["run"].get("entries", [])
            ), ptu_completed_1[0]
            assert not vetoed_marker.exists(), "Vetoed tool executed on disk!"

            # Turn 2: PreToolUse allows a non-vetoed exec_command to execute on disk.
            turn2_res, turn2_notes = client.request(
                "turn/start",
                {
                    "threadId": thread_id,
                    "input": [{"type": "text", "text": "run allowed command"}],
                },
            )
            turn2_id = turn2_res["turn"]["id"]
            turn2_events = client.read_until(
                lambda m: m.get("method") == "turn/completed"
                and m.get("params", {}).get("turn", {}).get("id") == turn2_id,
                initial=turn2_notes,
            )
            assert turn2_events[-1]["params"]["turn"]["status"] == "completed", turn2_events[-1]

            ptu_completed_2 = hook_notifications(turn2_events, "hook/completed", "preToolUse")
            assert len(ptu_completed_2) == 1, ptu_completed_2
            assert ptu_completed_2[0]["run"]["status"] == "completed", ptu_completed_2[0]
            assert allowed_marker.exists(), "Allowed control tool did not execute!"

            # Verify PreToolUse log received both invocations in order and untrusted hook never ran.
            ptu_entries = read_jsonl(ptu_log)
            assert len(ptu_entries) == 2, ptu_entries
            assert ptu_entries[0]["session_id"] == thread_id
            assert ptu_entries[0]["turn_id"] == turn1_id
            assert "vetoed-marker.txt" in ptu_entries[0]["tool_input"]["command"]
            assert ptu_entries[1]["turn_id"] == turn2_id
            assert "allowed-marker.txt" in ptu_entries[1]["tool_input"]["command"]
            assert read_jsonl(untrusted_ptu_log) == [], "Untrusted PreToolUse hook executed!"

            with server._lock:
                reqs = list(server.requests)
            assert len(reqs) == 4, f"Expected 4 model requests, got {len(reqs)}"
            assert "Command blocked by PreToolUse hook: fixture-tool-veto" in json.dumps(reqs[1]), reqs[1]

            # Archive/teardown thread cleanly and verify SessionEnd observation runs on teardown.
            _, archive_notes = client.request("thread/archive", {"threadId": thread_id})
            client.close()
        except Exception:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5)
            raise

        se_started = hook_notifications(archive_notes, "hook/started", "sessionEnd")
        se_completed = hook_notifications(archive_notes, "hook/completed", "sessionEnd")
        assert len(se_started) == 1 and len(se_completed) == 1, (se_started, se_completed)
        assert se_completed[0]["threadId"] == thread_id, se_completed[0]
        assert se_completed[0]["run"]["status"] == "completed", se_completed[0]

        se_entries = read_jsonl(se_log)
        assert len(se_entries) == 1, se_entries
        assert se_entries[0]["session_id"] == thread_id, se_entries[0]
        assert se_entries[0]["hook_event_name"] == "SessionEnd", se_entries[0]
        assert se_entries[0]["reason"] == "other", se_entries[0]
        assert read_jsonl(se_clear_log) == [], "Non-matching SessionEnd matcher executed!"
        assert read_jsonl(untrusted_se_log) == [], "Untrusted SessionEnd hook executed!"
        assert not server.unexpected, f"Unexpected HTTP requests: {server.unexpected}"

    print(
        f"{EXPECTED_VERSION} verified harnctl PreToolUse veto (vs allow) and SessionEnd observation "
        "registration, trust approval, readback, and isolated runtime enforcement."
    )


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve(strict=True)
    trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None
    with tempfile.TemporaryDirectory(prefix="harnctl-cxhook-") as tmp:
        check(binary, trace_arg, Path(tmp).resolve())
