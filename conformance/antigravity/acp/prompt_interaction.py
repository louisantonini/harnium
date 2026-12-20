"""Loopback conformance for AGY ACP permission prompt and elicitation question fidelity against native agy acp oracle."""

MEMBERS = ["acp.permission.prompt", "acp.elicitation.question"]

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import threading

ROOT_DIR = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT_DIR / "cleanup" / "antigravity"))
from loopback_fixture import init_dummy_auth, isolated_env, seed_gemini_cli_home  # noqa: E402


class _ReusableServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True


class PromptInteractionServer:
    def __init__(self, target_file: Path):
        self.target_file = target_file

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_POST(self):
                length = int(self.headers.get("content-length", 0))
                body = json.loads(self.rfile.read(length))
                if "flash-lite" in self.path:
                    parts = [{"text": "title"}]
                else:
                    contents = body.get("contents", [])
                    serialized = json.dumps(contents)
                    fr_count = sum(
                        1
                        for c in contents
                        for p in c.get("parts", [])
                        if "functionResponse" in p
                    )
                    if "PERM_TEST" in serialized:
                        if fr_count == 0:
                            parts = [
                                {"thought": True, "text": "HIDDEN_THOUGHT_PERM_42"},
                                {
                                    "functionCall": {
                                        "name": "run_command",
                                        "args": {
                                            "CommandLine": f"echo hi > {target_file}",
                                            "toolSummary": "Write test file",
                                            "WaitMsBeforeAsync": 5000,
                                        },
                                    }
                                },
                            ]
                        else:
                            parts = [{"text": "PERM_DONE"}]
                    elif "QUESTION_TEST" in serialized:
                        if fr_count == 0:
                            parts = [
                                {"thought": True, "text": "HIDDEN_THOUGHT_Q_99"},
                                {
                                    "functionCall": {
                                        "name": "ask_question",
                                        "args": {
                                            "questions": [
                                                {
                                                    "question": "Pick color",
                                                    "options": ["Blue", "Yellow"],
                                                    "is_multi_select": False,
                                                },
                                                {
                                                    "question": "Pick tags",
                                                    "options": ["Alpha", "Beta"],
                                                    "is_multi_select": True,
                                                },
                                            ]
                                        },
                                    }
                                },
                            ]
                        elif fr_count == 1:
                            first_resp = contents[-1]["parts"][0]["functionResponse"]["response"]["output"]
                            parts = [
                                {
                                    "functionCall": {
                                        "name": "ask_question",
                                        "args": {
                                            "questions": [
                                                {
                                                    "question": f"Confirm ({first_resp})",
                                                    "options": ["Yes", "No"],
                                                    "is_multi_select": False,
                                                }
                                            ]
                                        },
                                    }
                                }
                            ]
                        else:
                            frs = [
                                p["functionResponse"]
                                for c in contents
                                for p in c.get("parts", [])
                                if "functionResponse" in p
                            ]
                            parts = [{"text": f"Q_DONE:{frs[0]['response']['output']}"}]
                    else:
                        parts = [{"text": "PLAIN_DONE"}]

                chunk = {
                    "candidates": [
                        {
                            "content": {"parts": parts, "role": "model"},
                            "finishReason": "STOP",
                            "index": 0,
                        }
                    ],
                    "usageMetadata": {
                        "promptTokenCount": 12,
                        "candidatesTokenCount": 4,
                        "totalTokenCount": 19,
                        "thoughtsTokenCount": 3,
                    },
                }
                payload = f"data: {json.dumps(chunk)}\n\n".encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Content-Length", str(len(payload)))
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.write(payload)
                self.wfile.flush()

            def log_message(self, *args):
                pass

        self._server = _ReusableServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self._server.server_port}"

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, *args):
        self._server.shutdown()
        self._server.server_close()


def native_oracle_run(proj: Path, env: dict[str, str], mode_kind: str):
    """Run real `agy acp` directly to capture native ACP protocol oracle frames."""
    proc = subprocess.Popen(
        ["agy", "acp", "--disable-telemetry"],
        cwd=proj,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        bufsize=1,
    )
    assert proc.stdin is not None and proc.stdout is not None

    def rpc(rid, method, params):
        proc.stdin.write(json.dumps({"jsonrpc": "2.0", "id": rid, "method": method, "params": params}) + "\n")
        proc.stdin.flush()

    try:
        rpc(1, "initialize", {"protocolVersion": 1, "clientCapabilities": {"elicitation": {"form": {}}}})
        while json.loads(proc.stdout.readline()).get("id") != 1:
            pass
        rpc(2, "session/new", {"cwd": str(proj), "mcpServers": []})
        while True:
            m = json.loads(proc.stdout.readline())
            if m.get("id") == 2:
                sid = m["result"]["sessionId"]
                break
        for rid, cfg_id, val in (
            (3, "model", "gemini-4-hydrogen"),
            (4, "thought_level", "low"),
            (5, "mode", "plan"),
        ):
            rpc(rid, "session/set_config_option", {"sessionId": sid, "configId": cfg_id, "value": val})
            while json.loads(proc.stdout.readline()).get("id") != rid:
                pass

        prompt_text = "PERM_TEST" if mode_kind == "perm" else "QUESTION_TEST"
        rpc(6, "session/prompt", {"sessionId": sid, "prompt": [{"type": "text", "text": prompt_text}]})
        updates = []
        client_reqs = []
        prompt_result = None
        while True:
            msg = json.loads(proc.stdout.readline())
            method = msg.get("method")
            if method == "session/update":
                upd = msg["params"]["update"]
                if upd.get("sessionUpdate") != "available_commands_update":
                    updates.append(upd)
            elif method == "session/request_permission":
                client_reqs.append(msg)
                opt_id = next(o["optionId"] for o in msg["params"]["options"] if o["kind"] == "reject_once")
                proc.stdin.write(
                    json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": {"outcome": {"outcome": "selected", "optionId": opt_id}}}) + "\n"
                )
                proc.stdin.flush()
            elif method == "elicitation/create":
                client_reqs.append(msg)
                if len(client_reqs) == 1:
                    reply = {"action": "accept", "content": {"q1": "2", "q2": ["1", "2"], "q2_other": "Gamma"}}
                else:
                    reply = {"action": "decline"}
                proc.stdin.write(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": reply}) + "\n")
                proc.stdin.flush()
            elif msg.get("id") == 6:
                prompt_result = msg["result"]
                break
        return sid, client_reqs, updates, prompt_result
    finally:
        proc.stdin.close()
        proc.wait(timeout=5)


cli = [
    Path(sys.argv[1]).resolve(),
    "antigravity",
    *([f"--trace={Path(sys.argv[2]).resolve()}"] if len(sys.argv) > 2 else []),
]

with tempfile.TemporaryDirectory() as work:
    root = Path(work).resolve()
    home = root / "home"
    proj = root / "project"
    other = root / "other"
    proj.mkdir()
    other.mkdir()
    seed_gemini_cli_home(home)

    hook = root / "hook.py"
    hook.write_text(
        "#!/usr/bin/env python3\nimport json, sys\n"
        "d = json.load(sys.stdin)\n"
        "if d.get('hookEventName') == 'PreToolUse' and d.get('tool_name') == 'run_command':\n"
        "    print(json.dumps({'decision': 'force_ask', 'reason': 'loopback check'}))\n"
        "else:\n    print('{}')\n",
        encoding="utf-8",
    )
    hook.chmod(0o700)
    (proj / ".agents").mkdir()
    (proj / ".agents" / "hooks.json").write_text(
        json.dumps({"hooks": {"PreToolUse": [{"matcher": "*", "hooks": [{"type": "command", "command": str(hook)}]}]}}),
        encoding="utf-8",
    )

    target_file = proj / "denied_write.txt"
    with PromptInteractionServer(target_file) as srv:
        env = isolated_env(home, root, base_url=srv.url)
        init_dummy_auth(env, home)

        # 1. Native oracle vs harnctl acp permission prompt
        _, oracle_perm_reqs, oracle_perm_updates, oracle_perm_res = native_oracle_run(proj, env, "perm")
        assert len(oracle_perm_reqs) == 1
        oracle_perm = oracle_perm_reqs[0]["params"]

        with subprocess.Popen(
            [
                *cli,
                "acp",
                "permission",
                "prompt",
                "--project",
                str(proj),
                "--model",
                "gemini-4-hydrogen",
                "--effort",
                "low",
                "--mode",
                "plan",
                "--timeout-ms",
                "10000",
                "--text",
                "PERM_TEST",
            ],
            cwd=root,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        ) as proc:
            try:
                assert select.select([proc.stdout], [], [], 30)[0], "timed out waiting for permission_request"
                line = proc.stdout.readline()
                assert line, proc.stderr.read()
                req_ev = json.loads(line)
                assert req_ev["event"] == "permission_request", req_ev
                assert [o["option_id"] for o in req_ev["options"]] == [o["optionId"] for o in oracle_perm["options"]]
                assert [o["kind"] for o in req_ev["options"]] == [o["kind"] for o in oracle_perm["options"]]
                assert req_ev["tool_call"]["name"] == oracle_perm["toolCall"].get("name")
                assert req_ev["tool_call"]["kind"] == oracle_perm["toolCall"].get("kind")
                assert req_ev["tool_call"]["args"] == oracle_perm["toolCall"].get("args")
                assert req_ev["tool_call"]["raw_input"] == oracle_perm["toolCall"].get("rawInput")

                answer = {k: req_ev[k] for k in ("session_id", "request_id", "tool_call_id")}
                answer["decision"] = "reject_once"
                out, err = proc.communicate((json.dumps(answer) + "\n").encode(), timeout=30)
                assert proc.returncode == 0, err.decode()
                assert b"HIDDEN_THOUGHT_PERM_42" not in out and b"HIDDEN_THOUGHT_PERM_42" not in err
                decided, completed = map(json.loads, out.decode().splitlines())
                assert decided["event"] == "permission_decided" and decided["outcome"] == "selected"
                assert decided["option_kind"] == "reject_once"
                assert completed["event"] == "turn_completed" and completed["permission_handled"] is True
                assert completed["stop_reason"] == oracle_perm_res["stopReason"]
                assert completed["usage"] == oracle_perm_res["usage"]
                assert completed["settings"] == {"model": "gemini-4-hydrogen", "thought_level": "low", "mode": "plan"}
                assert completed["omitted"]["agent_thought_chunk"] == {
                    "omitted": True,
                    "count": 1,
                    "bytes": len("HIDDEN_THOUGHT_PERM_42"),
                    "reason": "hidden_reasoning",
                }
                turn_updates = [
                    u for u in completed["updates"]
                    if u["session_update"] not in ("available_commands_update", "current_mode_update", "config_option_update")
                    and not (u["session_update"] == "usage_update" and u.get("used") == 0)
                ]
                oracle_turn = [
                    u for u in oracle_perm_updates
                    if u["sessionUpdate"] not in ("available_commands_update", "current_mode_update", "config_option_update")
                    and not (u["sessionUpdate"] == "usage_update" and u.get("used") == 0)
                ]
                observed_kinds = [u["session_update"] for u in turn_updates]
                oracle_kinds = [u["sessionUpdate"] for u in oracle_turn]
                assert "agent_thought_chunk" in observed_kinds and "tool_call" in observed_kinds
                assert observed_kinds.index("agent_thought_chunk") < observed_kinds.index("tool_call")
                assert observed_kinds.index("tool_call") < observed_kinds.index("tool_call_update")
                assert all(t["tool_call_id"] == req_ev["tool_call_id"] for t in completed["tool_calls"])
                oracle_tools = [u for u in oracle_turn if u["sessionUpdate"] in ("tool_call", "tool_call_update")]
                assert completed["tool_calls"][0]["name"] == oracle_tools[0]["name"]
                assert completed["tool_calls"][-1]["status"] == oracle_tools[-1]["status"]
                assert completed["tool_calls"][-1]["redacted"] is True
                for raw_key, out_key in (
                    ("args", "args"),
                    ("rawInput", "raw_input"),
                    ("rawOutput", "raw_output"),
                    ("locations", "locations"),
                    ("content", "content"),
                    ("title", "title"),
                ):
                    assert out_key not in completed["tool_calls"][-1], completed["tool_calls"][-1]
                    if raw_key in oracle_tools[-1]:
                        assert raw_key in completed["tool_calls"][-1]["redacted_fields"], completed["tool_calls"][-1]
                assert str(target_file) not in json.dumps(completed)
                oracle_usages = [u for u in oracle_turn if u["sessionUpdate"] == "usage_update"]
                observed_usages = [u for u in completed["usage_updates"] if u.get("used", 0) > 0]
                assert len(observed_usages) >= 1 and observed_usages[-1]["used"] == oracle_usages[-1]["used"]
                assert observed_usages[-1]["size"] == oracle_usages[-1]["size"]
                assert not target_file.exists()
            finally:
                proc.kill()

        # 2. Native oracle vs harnctl acp question prompt (multi-select + _other + 2nd question decline)
        _, oracle_q_reqs, oracle_q_updates, oracle_q_res = native_oracle_run(proj, env, "question")
        assert len(oracle_q_reqs) == 2

        with subprocess.Popen(
            [
                *cli,
                "acp",
                "question",
                "prompt",
                "--project",
                str(proj),
                "--model",
                "gemini-4-hydrogen",
                "--effort",
                "low",
                "--mode",
                "plan",
                "--timeout-ms",
                "10000",
                "--text",
                "QUESTION_TEST",
            ],
            cwd=root,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        ) as proc:
            try:
                assert select.select([proc.stdout], [], [], 30)[0], "timed out waiting for question 1"
                q1 = json.loads(proc.stdout.readline())
                assert q1["event"] == "question" and q1["mode"] == "form"
                assert q1["schema"] == oracle_q_reqs[0]["params"]["requestedSchema"]
                assert q1["message"] == oracle_q_reqs[0]["params"]["message"]
                ans1 = {
                    "request_id": q1["request_id"],
                    "session_id": q1["session_id"],
                    "tool_call_id": q1["tool_call_id"],
                    "action": "accept",
                    "content": {"q1": "2", "q2": ["1", "2"], "q2_other": "Gamma"},
                }
                proc.stdin.write((json.dumps(ans1) + "\n").encode())
                proc.stdin.flush()

                assert select.select([proc.stdout], [], [], 30)[0], "timed out waiting for question 2"
                q2 = json.loads(proc.stdout.readline())
                assert q2["event"] == "question" and q2["mode"] == "form"
                assert q2["schema"] == oracle_q_reqs[1]["params"]["requestedSchema"]
                ans2 = {
                    "request_id": q2["request_id"],
                    "session_id": q2["session_id"],
                    "tool_call_id": q2["tool_call_id"],
                    "action": "decline",
                }
                out, err = proc.communicate((json.dumps(ans2) + "\n").encode(), timeout=30)
                assert proc.returncode == 0, err.decode()
                assert b"HIDDEN_THOUGHT_Q_99" not in out and b"HIDDEN_THOUGHT_Q_99" not in err
                done = json.loads(out.decode())
                assert done["event"] == "turn_completed"
                assert done["answered"] is True and done["answered_count"] == 2
                assert [e["action"] for e in done["elicitations"]] == ["accept", "decline"]
                assert "Yellow" in done["text"] and "Alpha, Beta, Gamma" in done["text"]
                assert done["stop_reason"] == oracle_q_res["stopReason"]
                assert done["usage"] == oracle_q_res["usage"]
                assert done["settings"] == {"model": "gemini-4-hydrogen", "thought_level": "low", "mode": "plan"}
                assert done["omitted"]["agent_thought_chunk"] == {
                    "omitted": True,
                    "count": 1,
                    "bytes": len("HIDDEN_THOUGHT_Q_99"),
                    "reason": "hidden_reasoning",
                }
                q_turn_updates = [
                    u for u in done["updates"]
                    if u["session_update"] not in ("available_commands_update", "current_mode_update", "config_option_update")
                    and not (u["session_update"] == "usage_update" and u.get("used") == 0)
                ]
                oracle_q_turn = [
                    u for u in oracle_q_updates
                    if u["sessionUpdate"] not in ("available_commands_update", "current_mode_update", "config_option_update")
                    and not (u["sessionUpdate"] == "usage_update" and u.get("used") == 0)
                ]
                observed_q_kinds = [u["session_update"] for u in q_turn_updates]
                assert "agent_thought_chunk" in observed_q_kinds and "tool_call" in observed_q_kinds
                assert observed_q_kinds.index("agent_thought_chunk") < observed_q_kinds.index("tool_call")
                oracle_q_tools = [u for u in oracle_q_turn if u["sessionUpdate"] in ("tool_call", "tool_call_update")]
                assert done["tool_calls"][0]["name"] == oracle_q_tools[0]["name"]
                assert done["tool_calls"][-1]["status"] == oracle_q_tools[-1]["status"]
                assert {t["tool_call_id"] for t in done["tool_calls"]} == {q1["tool_call_id"], q2["tool_call_id"]}
                assert all(
                    not any(k in t for k in ("args", "raw_input", "raw_output", "locations", "content", "title"))
                    for t in done["tool_calls"]
                ), done["tool_calls"]
                oracle_q_usages = [u for u in oracle_q_turn if u["sessionUpdate"] == "usage_update"]
                observed_q_usages = [u for u in done["usage_updates"] if u.get("used", 0) > 0]
                assert len(observed_q_usages) >= 1 and observed_q_usages[-1]["used"] == oracle_q_usages[-1]["used"]
                q_sid = done["session_id"]
            finally:
                proc.kill()

        # 3. Negative unrelated-project guard on --session
        bad_proj = subprocess.run(
            [*cli, "acp", "question", "prompt", "--project", str(other), "--session", q_sid, "--timeout-ms", "2000", "--text", "PLAIN"],
            cwd=root,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=30,
        )
        assert bad_proj.returncode != 0 and not bad_proj.stdout

        # 4. Negative premature stdin on permission prompt
        premature = subprocess.run(
            [*cli, "acp", "permission", "prompt", "--project", str(proj), "--timeout-ms", "3000", "--text", "PERM_TEST"],
            cwd=root,
            env=env,
            input='{"request_id":1,"session_id":"s","tool_call_id":"t","decision":"allow_once"}\n',
            capture_output=True,
            text=True,
            timeout=30,
        )
        assert premature.returncode != 0 and "premature" in premature.stderr

print("AGY loopback permission_prompt and elicitation.question conformance verified against native agy acp.")
