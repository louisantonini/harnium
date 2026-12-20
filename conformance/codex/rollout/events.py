"""Scoped Codex persisted rollout event recovery verification across multi_agent_v2 and default mode."""

MEMBERS = ["session.rollout.events"]

import json
from pathlib import Path
import subprocess
import sys
import threading
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import codex_fixture

binary = Path(sys.argv[1]).resolve(strict=True)
trace_arg = Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None


def run_cli(args, *, env, cwd):
    return subprocess.run(
        [binary, *args],
        cwd=cwd,
        env=env,
        stdin=subprocess.DEVNULL,
        timeout=30,
        capture_output=True,
        text=True,
    )


def ev_reasoning(item_id, summary_text):
    return {
        "type": "response.output_item.done",
        "item": {
            "type": "reasoning",
            "id": item_id,
            "summary": [{"type": "summary_text", "text": summary_text}],
            "content": [{"type": "reasoning_text", "text": f"RAW_HIDDEN_{summary_text}"}],
            "encrypted_content": f"ENC_HIDDEN_{summary_text}",
        },
    }


def ev_phase_message(item_id, text, phase):
    return {
        "type": "response.output_item.done",
        "item": {
            "type": "message",
            "role": "assistant",
            "id": item_id,
            "phase": phase,
            "content": [{"type": "output_text", "text": text}],
        },
    }


def namespaced_call(call_id, namespace, name, arguments, response_id):
    return [
        codex_fixture.ev_response_created(response_id),
        {
            "type": "response.output_item.done",
            "item": {
                "type": "function_call",
                "call_id": call_id,
                "namespace": namespace,
                "name": name,
                "arguments": json.dumps(arguments),
            },
        },
        codex_fixture.ev_completed(response_id),
    ]


def fn_call(call_id, name, arguments, response_id, *, reasoning_text=None, commentary_text=None):
    evs = [codex_fixture.ev_response_created(response_id)]
    if reasoning_text:
        evs.append(ev_reasoning(f"rs_{response_id}", reasoning_text))
    if commentary_text:
        evs.append(ev_phase_message(f"msg_c_{response_id}", commentary_text, "commentary"))
    evs.append(codex_fixture.ev_function_call(call_id, name, arguments))
    evs.append(codex_fixture.ev_completed(response_id))
    return evs


class StdioAppServer:
    """Minimal disposable stdio JSON-RPC helper for native fixture setup."""

    def __init__(self, env, project):
        self._proc = subprocess.Popen(
            ["codex", "app-server", "--listen", "stdio://"],
            cwd=project,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
        )
        self._req_id = 0
        self.call(
            "initialize",
            {
                "clientInfo": {"name": "harnctl-rollout-conformance", "version": "0.1.0"},
                "capabilities": {"experimentalApi": True},
            },
        )
        self.send({"method": "initialized"})

    def __enter__(self):
        return self

    def __exit__(self, exc_type, exc, tb):
        try:
            if self._proc.stdin:
                self._proc.stdin.close()
        except OSError:
            pass
        try:
            self._proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self._proc.kill()
            self._proc.wait()

    def send(self, obj):
        self._proc.stdin.write(json.dumps(obj) + "\n")
        self._proc.stdin.flush()

    def call(self, method, params=None):
        self._req_id += 1
        rid = self._req_id
        payload = {"id": rid, "method": method}
        if params is not None:
            payload["params"] = params
        self.send(payload)
        while True:
            line = self._proc.stdout.readline()
            if not line:
                raise RuntimeError(f"EOF waiting for {method}")
            msg = json.loads(line)
            if msg.get("id") == rid:
                if "error" in msg:
                    raise RuntimeError(f"{method} failed: {msg['error']}")
                return msg["result"]

    def run_turn(self, thread_id, prompt_text):
        turn = self.call(
            "turn/start",
            {"threadId": thread_id, "input": [{"type": "text", "text": prompt_text}]},
        )["turn"]
        turn_id = turn["id"]
        while True:
            line = self._proc.stdout.readline()
            if not line:
                raise RuntimeError("EOF waiting for turn/completed")
            msg = json.loads(line)
            if (
                msg.get("method") == "turn/completed"
                and msg.get("params", {}).get("threadId") == thread_id
                and msg.get("params", {}).get("turn", {}).get("id") == turn_id
            ):
                assert msg["params"]["turn"]["status"] == "completed", msg
                return turn_id


def make_responder():
    seq = [0]
    lock = threading.Lock()

    def next_rid():
        with lock:
            seq[0] += 1
            return f"resp_{seq[0]}"

    def responder(captured):
        user_texts = "\n".join(captured.input_texts(role="user"))
        body_str = json.dumps(captured.body or {})
        outputs = captured.function_call_outputs()
        rid = next_rid()

        # V2 multi_agent_v2 parent & child flow (spawn + wait + send_message + followup_task + repeated tools)
        if "V2_ROOT_PROMPT" in user_texts:
            if "sp_v2" not in outputs:
                return namespaced_call(
                    "sp_v2",
                    "collaboration",
                    "spawn_agent",
                    {"task_name": "worker_v2", "message": "V2_TASK_ASSIGN_1", "fork_turns": "none"},
                    rid,
                )
            if "wt_v2_1" not in outputs:
                return namespaced_call("wt_v2_1", "collaboration", "wait_agent", {"timeout_ms": 15000}, rid)
            if "sm_v2" not in outputs:
                return namespaced_call(
                    "sm_v2",
                    "collaboration",
                    "send_message",
                    {"target": "/root/worker_v2", "message": "V2_QUEUED_MAIL"},
                    rid,
                )
            if "fu_v2" not in outputs:
                return namespaced_call(
                    "fu_v2",
                    "collaboration",
                    "followup_task",
                    {"target": "/root/worker_v2", "message": "V2_TASK_FOLLOWUP_2"},
                    rid,
                )
            if "wt_v2_2" not in outputs:
                return namespaced_call("wt_v2_2", "collaboration", "wait_agent", {"timeout_ms": 15000}, rid)
            return codex_fixture.text_response("V2_ROOT_DONE", response_id=rid, item_id=f"msg_{rid}")

        if "V2_TASK_ASSIGN_1" in body_str and "V2_ROOT_PROMPT" not in user_texts:
            if "V2_TASK_FOLLOWUP_2" in body_str:
                if "cmd_v2_2" not in outputs:
                    return fn_call(
                        "cmd_v2_2",
                        "exec_command",
                        {"cmd": "echo V2_TOOL_2"},
                        rid,
                        reasoning_text="V2_REASON_2",
                        commentary_text="V2_COMM_2",
                    )
                return [
                    codex_fixture.ev_response_created(rid),
                    ev_phase_message(f"msg_f2_{rid}", "V2_CHILD_FINAL_2", "final_answer"),
                    codex_fixture.ev_completed(rid),
                ]
            if "cmd_v2_1" not in outputs:
                return fn_call(
                    "cmd_v2_1",
                    "exec_command",
                    {"cmd": "echo V2_TOOL_1"},
                    rid,
                    reasoning_text="V2_REASON_1",
                    commentary_text="V2_COMM_1",
                )
            return [
                codex_fixture.ev_response_created(rid),
                ev_phase_message(f"msg_f1_{rid}", "V2_CHILD_FINAL_1", "final_answer"),
                codex_fixture.ev_completed(rid),
            ]

        # Default mode (multi_agent_v1) parent & child flow
        if "V1_ROOT_PROMPT" in user_texts:
            if "sp_v1" not in outputs:
                return namespaced_call(
                    "sp_v1",
                    "multi_agent_v1",
                    "spawn_agent",
                    {"message": "V1_TASK_ASSIGN_1", "agent_type": "worker"},
                    rid,
                )
            if "wt_v1_1" not in outputs:
                cid = json.loads(outputs["sp_v1"])["agent_id"]
                return namespaced_call(
                    "wt_v1_1", "multi_agent_v1", "wait_agent", {"targets": [cid], "timeout_ms": 15000}, rid
                )
            if "si_v1" not in outputs:
                cid = json.loads(outputs["sp_v1"])["agent_id"]
                return namespaced_call(
                    "si_v1",
                    "multi_agent_v1",
                    "send_input",
                    {"target": cid, "message": "V1_FOLLOWUP_2"},
                    rid,
                )
            if "wt_v1_2" not in outputs:
                cid = json.loads(outputs["sp_v1"])["agent_id"]
                return namespaced_call(
                    "wt_v1_2", "multi_agent_v1", "wait_agent", {"targets": [cid], "timeout_ms": 15000}, rid
                )
            return codex_fixture.text_response("V1_ROOT_DONE", response_id=rid, item_id=f"msg_{rid}")

        if "V1_TASK_ASSIGN_1" in user_texts and "V1_ROOT_PROMPT" not in user_texts:
            if "V1_DIRECT_3" in body_str:
                return [
                    codex_fixture.ev_response_created(rid),
                    ev_phase_message(f"msg_d_{rid}", "V1_CHILD_FINAL_3", "final_answer"),
                    codex_fixture.ev_completed(rid),
                ]
            if "V1_FOLLOWUP_2" in body_str:
                if "cmd_v1_2" not in outputs:
                    return fn_call(
                        "cmd_v1_2",
                        "exec_command",
                        {"cmd": "echo V1_TOOL_2"},
                        rid,
                        reasoning_text="V1_REASON_2",
                        commentary_text="V1_COMM_2",
                    )
                return [
                    codex_fixture.ev_response_created(rid),
                    ev_phase_message(f"msg_f2_{rid}", "V1_CHILD_FINAL_2", "final_answer"),
                    codex_fixture.ev_completed(rid),
                ]
            if "cmd_v1_1" not in outputs:
                return fn_call(
                    "cmd_v1_1",
                    "exec_command",
                    {"cmd": "echo V1_TOOL_1"},
                    rid,
                    reasoning_text="V1_REASON_1",
                    commentary_text="V1_COMM_1",
                )
            return [
                codex_fixture.ev_response_created(rid),
                ev_phase_message(f"msg_f1_{rid}", "V1_CHILD_FINAL_1", "final_answer"),
                codex_fixture.ev_completed(rid),
            ]

        return codex_fixture.text_response("ARCHIVED_ROOT_DONE", response_id=rid, item_id=f"msg_{rid}")

    return responder


def load_native_rollout(path: Path):
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]


SENSITIVE_KEYS_LOWER = {
    "base_instructions", "baseinstructions", "developer_instructions", "developerinstructions",
    "user_instructions", "userinstructions", "system_prompt", "systemprompt",
    "raw_content", "rawcontent", "encrypted_content", "encryptedcontent",
    "thinking", "thought_signature", "thoughtsignature",
    "authorization", "api_key", "apikey", "x-api-key", "x_api_key",
    "access_token", "accesstoken", "refresh_token", "refreshtoken",
    "id_token", "idtoken", "auth_token", "authtoken",
    "bearer_token", "bearertoken", "client_secret", "clientsecret",
    "credentials", "secret", "password", "private_key", "privatekey",
    "cookie", "set_cookie", "set-cookie",
}


def oracle_is_env_snapshot(payload: dict) -> bool:
    pt = payload.get("internal_chat_message_metadata_passthrough")
    if isinstance(pt, dict) and isinstance(pt.get("content_item_kinds"), list) and pt["content_item_kinds"]:
        return all(
            isinstance(k, str) and k.startswith(("environments.", "permissions.", "host_skills."))
            for k in pt["content_item_kinds"]
        )
    content = payload.get("content")
    if not isinstance(content, list) or not content:
        return False
    return all(
        isinstance(p, dict)
        and p.get("type") == "input_text"
        and isinstance(p.get("text"), str)
        and p["text"].strip().startswith("<environment_context>")
        and p["text"].strip().endswith("</environment_context>")
        for p in content
    )


def oracle_should_exclude(native_line: dict) -> bool:
    rtype = native_line["type"]
    payload = native_line.get("payload")
    if rtype == "world_state":
        return True
    if rtype == "response_item" and isinstance(payload, dict) and payload.get("type") == "message":
        role = payload.get("role")
        if role in ("developer", "system"):
            return True
        if role == "user" and oracle_is_env_snapshot(payload):
            return True
    known = {
        "session_meta", "world_state", "turn_context", "token_usage_record",
        "response_item", "event_msg", "inter_agent_communication_metadata",
    }
    return rtype not in known


def assert_sanitized_oracle(native_val, actual_val, omitted_set: set, *, allow_agent_encrypted=False, raw_reasoning_keys=()):
    if isinstance(native_val, dict):
        assert isinstance(actual_val, dict), (native_val, actual_val)
        is_agent_enc = allow_agent_encrypted and native_val.get("type") == "encrypted_content"
        for k, v in native_val.items():
            if k == "internal_chat_message_metadata_passthrough":
                assert k not in actual_val and k in omitted_set, (k, omitted_set)
                continue
            if k == "encrypted_content" and is_agent_enc:
                assert k in actual_val, (k, actual_val)
                assert_sanitized_oracle(v, actual_val[k], omitted_set)
                continue
            if (k.lower() in SENSITIVE_KEYS_LOWER or k in raw_reasoning_keys) and v is not None:
                assert k not in actual_val and k in omitted_set, (k, omitted_set)
                continue
            assert k in actual_val, (k, actual_val.keys())
            next_agent_enc = allow_agent_encrypted and k == "content"
            assert_sanitized_oracle(v, actual_val[k], omitted_set, allow_agent_encrypted=next_agent_enc)
    elif isinstance(native_val, list):
        assert isinstance(actual_val, list) and len(native_val) == len(actual_val), (native_val, actual_val)
        for nv, av in zip(native_val, actual_val):
            assert_sanitized_oracle(nv, av, omitted_set, allow_agent_encrypted=allow_agent_encrypted)
    else:
        assert actual_val == native_val, (native_val, actual_val)


def assert_matches_native_rollout(result: dict, native_lines: list[dict]):
    recs = result["records"]
    assert len(recs) == len(native_lines) == result["record_count"]
    expected_excluded = 0
    expected_redacted = 0
    expected_reasons: dict[str, int] = {}

    for idx, (rec, raw) in enumerate(zip(recs, native_lines)):
        assert rec["line_index"] == idx
        assert rec["ordinal"] == raw.get("ordinal")
        assert rec["timestamp"] == raw.get("timestamp")
        assert rec["record_type"] == raw["type"]
        omitted_set = set(rec["omitted_fields"])

        # Top-level unknown RolloutLine keys must be preserved (sanitized) in extra_fields.
        raw_extras = {k: v for k, v in raw.items() if k not in {"type", "ordinal", "timestamp", "payload"}}
        if raw_extras:
            assert_sanitized_oracle(raw_extras, rec["extra_fields"] or {}, omitted_set)
        else:
            assert rec["extra_fields"] is None

        should_excl = oracle_should_exclude(raw)
        assert rec["excluded"] is should_excl, (idx, raw["type"], rec)
        if should_excl:
            expected_excluded += 1
            assert rec["data"] is None
            assert rec["omitted_fields"] and rec["exclusion_reasons"], rec
        else:
            if rec["omitted_fields"]:
                expected_redacted += 1
            payload = raw.get("payload")
            rtype = raw["type"]
            is_agent_msg = rtype == "response_item" and isinstance(payload, dict) and payload.get("type") == "agent_message"
            is_reasoning_item = rtype == "response_item" and isinstance(payload, dict) and payload.get("type") == "reasoning"
            is_reasoning_evt = (
                rtype == "event_msg" and isinstance(payload, dict)
                and isinstance(payload.get("item"), dict) and payload["item"].get("type") == "Reasoning"
            )
            if is_reasoning_item:
                assert_sanitized_oracle(payload, rec["data"], omitted_set, raw_reasoning_keys=("content", "raw_content", "encrypted_content"))
            elif is_reasoning_evt:
                # Check top-level payload keys and nested Reasoning item with raw_reasoning_keys.
                assert_sanitized_oracle(
                    {k: v for k, v in payload.items() if k != "item"},
                    {k: v for k, v in rec["data"].items() if k != "item"},
                    omitted_set,
                )
                assert_sanitized_oracle(payload["item"], rec["data"]["item"], omitted_set, raw_reasoning_keys=("content", "raw_content", "encrypted_content"))
            elif is_agent_msg:
                assert_sanitized_oracle(payload, rec["data"], omitted_set, allow_agent_encrypted=True)
            else:
                assert_sanitized_oracle(payload, rec["data"], omitted_set)

        for reason in rec["exclusion_reasons"]:
            expected_reasons[reason] = expected_reasons.get(reason, 0) + 1

    excl = result["exclusions"]
    assert excl["stripped_internal_wrappers"] == ["internal_chat_message_metadata_passthrough"]
    assert excl["excluded_record_count"] == expected_excluded
    assert excl["redacted_field_record_count"] == expected_redacted
    assert excl["by_reason"] == expected_reasons
    assert excl["scanned_excluded_record_count"] == expected_excluded
    assert excl["scanned_redacted_field_record_count"] == expected_redacted
    assert excl["scanned_by_reason"] == expected_reasons


with codex_fixture.CodexFixture(responder=make_responder()) as fx:
    proj_a = fx.project
    proj_b = fx.root / "proj-b"
    proj_b.mkdir()

    # 1. Seed default mode (multi_agent_v1) parent + child + direct child turn + archived root.
    with StdioAppServer(fx.env, proj_a) as srv:
        p_v1 = srv.call("thread/start", {"cwd": str(proj_a), "ephemeral": False})["thread"]["id"]
        srv.run_turn(p_v1, "V1_ROOT_PROMPT")
        time.sleep(0.2)
        v1_children = srv.call("thread/list", {"cwd": str(proj_a), "parentThreadId": p_v1})["data"]
        assert len(v1_children) == 1, v1_children
        c_v1 = v1_children[0]["id"]
        srv.run_turn(c_v1, "V1_DIRECT_3")
        p_v1_path = Path(srv.call("thread/read", {"threadId": p_v1, "includeTurns": False})["thread"]["path"])
        c_v1_path = Path(srv.call("thread/read", {"threadId": c_v1, "includeTurns": False})["thread"]["path"])

        # Other-project thread to verify strict cross-project isolation.
        p_other = srv.call("thread/start", {"cwd": str(proj_b), "ephemeral": False})["thread"]["id"]
        srv.run_turn(p_other, "BETA_SECRET_PROMPT")

        # Archived root thread to verify archived_sessions path resolution.
        p_arch = srv.call("thread/start", {"cwd": str(proj_a), "ephemeral": False})["thread"]["id"]
        srv.run_turn(p_arch, "ARCHIVED_ROOT_PROMPT")
        srv.call("thread/archive", {"threadId": p_arch})
        arch_path = Path(srv.call("thread/read", {"threadId": p_arch, "includeTurns": False})["thread"]["path"])
        assert "archived_sessions" in arch_path.parts, arch_path

    # 2. Enable multi_agent_v2 and seed V2 parent + multi-turn child.
    cfg_path = fx.codex_home / "config.toml"
    cfg_path.write_text(
        cfg_path.read_text(encoding="utf-8").replace("plugins = false\n", "plugins = false\nmulti_agent_v2 = true\n"),
        encoding="utf-8",
    )
    with StdioAppServer(fx.env, proj_a) as srv:
        p_v2 = srv.call("thread/start", {"cwd": str(proj_a), "ephemeral": False})["thread"]["id"]
        srv.run_turn(p_v2, "V2_ROOT_PROMPT")
        time.sleep(0.2)
        v2_children = srv.call("thread/list", {"cwd": str(proj_a), "parentThreadId": p_v2})["data"]
        assert len(v2_children) == 1, v2_children
        c_v2 = v2_children[0]["id"]
        p_v2_path = Path(srv.call("thread/read", {"threadId": p_v2, "includeTurns": False})["thread"]["path"])
        c_v2_path = Path(srv.call("thread/read", {"threadId": c_v2, "includeTurns": False})["thread"]["path"])

    assert not fx.server.unexpected_requests, fx.server.unexpected_requests

    trace_file = trace_arg if trace_arg is not None else fx.root / "trace.jsonl"
    if not trace_file.exists():
        trace_file.touch(mode=0o600)

    # Discovery & --help checks (no trace emitted on --help).
    help_res = run_cli(["codex", "--trace", "rollout", "session", "events", "--help"], env=fx.env, cwd=proj_a)
    assert help_res.returncode == 0 and not help_res.stderr, help_res.stderr
    for tok in ("--project <DIR>", "--parent <PARENT_THREAD_ID>", "--turn <TURN_ID>", "--kind <KIND>", "--cursor <CURSOR>", "--limit <COUNT>", "<THREAD_ID>"):
        assert tok in help_res.stdout, (tok, help_res.stdout)

    caps = json.loads(run_cli(["codex", "bindings"], env=fx.env, cwd=proj_a).stdout)["result"]
    assert caps["commands"]["rollout session events"] == "session.rollout.events"
    entry = caps["interfaces"]["rollout"]["session.rollout.events"]
    assert entry["implemented"] is True and entry["available"] is True
    assert entry["implementation"]["mechanism"] == "filesystem"

    # 3. Compare App Server vs Rollout on V2 child (native oracle comparison).
    app_v2_child = json.loads(
        run_cli(["codex", "app-server", "session", "read", "--project", str(proj_a), c_v2, "--include-turns"], env=fx.env, cwd=proj_b).stdout
    )["result"]["thread"]
    app_v2_item_types = [it["type"] for t in app_v2_child["turns"] for it in t["items"]]
    assert "userMessage" not in app_v2_item_types, app_v2_item_types  # Native App Server drops V2 agent_message inputs.
    assert app_v2_item_types.count("commandExecution") == 2
    assert app_v2_item_types.count("agentMessage") == 4  # 2 commentary + 2 final_answer

    app_v2_turns = json.loads(
        run_cli(["codex", "app-server", "session", "turns", "--project", str(proj_a), c_v2, "--items-view", "full"], env=fx.env, cwd=proj_b).stdout
    )["result"]
    assert len(app_v2_turns["data"]) == 2
    assert all(it["type"] != "userMessage" for t in app_v2_turns["data"] for it in t["items"])

    # Rollout recovery on parent-verified V2 child.
    rollout_v2_res = run_cli(
        ["codex", f"--trace={trace_file}", "rollout", "session", "events", "--project", str(proj_a), "--parent", p_v2, c_v2],
        env=fx.env,
        cwd=proj_b,
    )
    assert rollout_v2_res.returncode == 0, rollout_v2_res.stderr
    rollout_v2_json = json.loads(rollout_v2_res.stdout)
    assert rollout_v2_json["meta"] == dict(
        harness="codex",
        namespace="rollout",
        binding="session.rollout.events",
        implementation="rollout-file",
        outcome="observed",
    )
    rv2 = rollout_v2_json["result"]
    native_v2_lines = load_native_rollout(c_v2_path)
    assert_matches_native_rollout(rv2, native_v2_lines)
    assert rv2["source"] == "rollout"
    assert rv2["thread_id"] == c_v2
    assert rv2["parent_thread_id"] == p_v2
    assert rv2["thread"]["agent_path"] == "/root/worker_v2"
    assert rv2["thread"]["multi_agent_version"] == "v2"
    assert rv2["record_count"] == len(native_v2_lines)
    assert rv2["truncated"] is False and rv2["next_cursor"] is None

    recs = rv2["records"]
    assert [r["line_index"] for r in recs] == list(range(len(native_v2_lines)))
    assert [r["ordinal"] for r in recs] == [line.get("ordinal") for line in native_v2_lines]

    # Verify all 3 V2 inter-agent inputs (spawn, queued send_message, followup_task) with roles, IDs, ordering & trigger_turn.
    agent_msgs = [r for r in recs if r["category"] == "agent_message"]
    assert len(agent_msgs) == 3, agent_msgs
    assert [(m["data"]["message_type"], m["data"]["body"], m["data"]["trigger_turn"], m["data"]["author"], m["data"]["recipient"]) for m in agent_msgs] == [
        ("NEW_TASK", "V2_TASK_ASSIGN_1", True, "/root", "/root/worker_v2"),
        ("MESSAGE", "V2_QUEUED_MAIL", False, "/root", "/root/worker_v2"),
        ("NEW_TASK", "V2_TASK_FOLLOWUP_2", True, "/root", "/root/worker_v2"),
    ]
    assert all(m["turn_id"] and m["item_id"] for m in agent_msgs)

    # Verify assistant outputs, phases, tool calls, and lifecycle events omitted by App Server.
    assistant_msgs = [r for r in recs if r["category"] == "message" and r["role"] == "assistant"]
    assert [(m["data"]["phase"], m["data"]["text"]) for m in assistant_msgs] == [
        ("commentary", "V2_COMM_1"),
        ("final_answer", "V2_CHILD_FINAL_1"),
        ("commentary", "V2_COMM_2"),
        ("final_answer", "V2_CHILD_FINAL_2"),
    ]
    fn_calls = [r for r in recs if r["category"] == "tool" and r["event_kind"] == "function_call"]
    fn_outputs = [r for r in recs if r["category"] == "tool" and r["event_kind"] == "function_call_output"]
    cmd_completed = [
        r for r in recs
        if r["category"] == "tool" and r["event_kind"] == "item_completed" and r["data"]["item"]["type"] == "CommandExecution"
    ]
    assert [c["data"]["call_id"] for c in fn_calls] == ["cmd_v2_1", "cmd_v2_2"]
    assert [o["data"]["call_id"] for o in fn_outputs] == ["cmd_v2_1", "cmd_v2_2"]
    assert [c["data"]["item"]["aggregated_output"].strip() for c in cmd_completed] == ["V2_TOOL_1", "V2_TOOL_2"]
    lifecycle_kinds = [r["event_kind"] for r in recs if r["category"] == "lifecycle"]
    assert lifecycle_kinds.count("task_started") == 2 and lifecycle_kinds.count("task_complete") == 2

    # Verify protected-content exclusions & zero leakage of raw hidden reasoning / prompts / env snapshots.
    dump_v2 = json.dumps(rv2)
    for forbidden in ("You are a coding agent", "<skills_instructions>", "<permissions instructions>", "<environment_context>", "RAW_HIDDEN_V2_REASON_1", "ENC_HIDDEN_V2_REASON_1", "RAW_HIDDEN_V2_REASON_2"):
        assert forbidden not in dump_v2, forbidden
    assert "base_instructions" in recs[0]["omitted_fields"]
    excluded_recs = [r for r in recs if r["excluded"]]
    assert rv2["exclusions"]["excluded_record_count"] == len(excluded_recs)
    assert any("internal_prompt" in r["exclusion_reasons"] for r in excluded_recs)
    assert any("environment_snapshot" in r["exclusion_reasons"] for r in excluded_recs)

    # 4. Scoped V2 root recovers root collaboration calls & child FINAL_ANSWER deliveries.
    root_v2_res = run_cli(["codex", "rollout", "session", "events", "--project", str(proj_a), p_v2], env=fx.env, cwd=proj_b)
    assert root_v2_res.returncode == 0, root_v2_res.stderr
    rv2_root = json.loads(root_v2_res.stdout)["result"]
    native_p_v2_lines = load_native_rollout(p_v2_path)
    assert_matches_native_rollout(rv2_root, native_p_v2_lines)
    root_agent_deliveries = [r for r in rv2_root["records"] if r["category"] == "agent_message"]
    assert [(m["data"]["message_type"], m["data"]["body"], m["data"]["author"], m["data"]["recipient"]) for m in root_agent_deliveries] == [
        ("FINAL_ANSWER", "V2_CHILD_FINAL_1", "/root/worker_v2", "/root"),
        ("FINAL_ANSWER", "V2_CHILD_FINAL_2", "/root/worker_v2", "/root"),
    ]
    root_collab_calls = [r["data"]["name"] for r in rv2_root["records"] if r["category"] == "tool" and r["event_kind"] == "function_call"]
    assert root_collab_calls == ["spawn_agent", "wait_agent", "send_message", "followup_task", "wait_agent"]

    # 5. Archived root rollout resolution.
    arch_res = run_cli(["codex", "rollout", "session", "events", "--project", str(proj_a), p_arch], env=fx.env, cwd=proj_b)
    assert arch_res.returncode == 0, arch_res.stderr
    assert_matches_native_rollout(json.loads(arch_res.stdout)["result"], load_native_rollout(arch_path))

    # 6. Compare against default mode (multi_agent_v1) child & root.
    rv1 = json.loads(
        run_cli(["codex", "rollout", "session", "events", "--project", str(proj_a), "--parent", p_v1, c_v1], env=fx.env, cwd=proj_b).stdout
    )["result"]
    assert_matches_native_rollout(rv1, load_native_rollout(c_v1_path))
    assert rv1["thread"]["agent_role"] == "worker"
    assert rv1["thread"]["agent_path"] is None
    assert [r for r in rv1["records"] if r["category"] == "agent_message"] == []
    v1_user_inputs = [r["data"]["text"] for r in rv1["records"] if r["category"] == "message" and r["role"] == "user"]
    assert v1_user_inputs == ["V1_TASK_ASSIGN_1", "V1_FOLLOWUP_2", "V1_DIRECT_3"]

    # 7. Pagination & caller-selected filtering preserve exact union and boundary metadata.
    paged_records = []
    cursor = None
    while True:
        cmd = ["codex", "rollout", "session", "events", "--project", str(proj_a), "--parent", p_v2, c_v2, "--limit", "7"]
        if cursor is not None:
            cmd.extend(["--cursor", cursor])
        page = json.loads(run_cli(cmd, env=fx.env, cwd=proj_b).stdout)["result"]
        paged_records.extend(page["records"])
        cursor = page["next_cursor"]
        if cursor is None:
            assert page["truncated"] is False and page["truncation_reason"] is None
            break
        assert page["truncated"] is True and page["truncation_reason"] == "limit"
    assert paged_records == recs

    first_turn_id = agent_msgs[0]["turn_id"]
    filtered = json.loads(
        run_cli(
            ["codex", "rollout", "session", "events", "--project", str(proj_a), "--parent", p_v2, c_v2, "--turn", first_turn_id, "--kind", "agent_message"],
            env=fx.env,
            cwd=proj_b,
        ).stdout
    )["result"]
    assert filtered["record_count"] == 1
    assert filtered["records"][0]["data"]["body"] == "V2_TASK_ASSIGN_1"
    assert filtered["exclusions"]["excluded_record_count"] == 0
    assert filtered["exclusions"]["scanned_excluded_record_count"] == rv2["exclusions"]["excluded_record_count"]
    assert filtered["exclusions"]["scanned_by_reason"] == rv2["exclusions"]["by_reason"]

    # 7b. Privacy negative & unknown field fidelity inside agent_message + RolloutLine top-level extras.
    orig_c_v2_text = c_v2_path.read_text(encoding="utf-8")
    injected_agent_line = {
        "timestamp": "2026-12-20T22:59:59.000Z",
        "ordinal": len(native_v2_lines),
        "type": "response_item",
        "custom_rollout_meta": {"trace": "keep-top", "access_token": "tok-leak-guard"},
        "payload": {
            "type": "agent_message",
            "id": "amsg_priv_check",
            "role": "assistant",
            "api_key": "sk-agent-leak-guard",
            "secret": "secret-leak-guard",
            "raw_content": "raw-agent-leak-guard",
            "custom_agent_attr": {"nested": "kept-nested", "password": "pw-leak-guard"},
            "content": [
                {"type": "input_text", "text": "Message Type: MESSAGE\nTask name: /root/worker_v2\nSender: /root\nPayload:\n"},
                {"type": "encrypted_content", "encrypted_content": "SAFE_V2_PAYLOAD_TEXT"},
            ],
            "internal_chat_message_metadata_passthrough": {"turn_id": first_turn_id},
        },
    }
    c_v2_path.write_text(orig_c_v2_text + json.dumps(injected_agent_line) + "\n", encoding="utf-8")
    priv_res = run_cli(
        ["codex", "rollout", "session", "events", "--project", str(proj_a), "--parent", p_v2, c_v2],
        env=fx.env,
        cwd=proj_b,
    )
    assert priv_res.returncode == 0, priv_res.stderr
    for leaked in ("tok-leak-guard", "sk-agent-leak-guard", "secret-leak-guard", "raw-agent-leak-guard", "pw-leak-guard"):
        assert leaked not in priv_res.stdout and leaked not in priv_res.stderr, leaked
    priv_json = json.loads(priv_res.stdout)["result"]
    assert_matches_native_rollout(priv_json, native_v2_lines + [injected_agent_line])
    last_rec = priv_json["records"][-1]
    assert last_rec["extra_fields"] == {"custom_rollout_meta": {"trace": "keep-top"}}
    assert last_rec["data"]["role"] == "assistant"
    assert last_rec["data"]["custom_agent_attr"] == {"nested": "kept-nested"}
    assert last_rec["data"]["body"] == "SAFE_V2_PAYLOAD_TEXT"
    assert {"api_key", "secret", "raw_content", "password", "access_token", "internal_chat_message_metadata_passthrough"} <= set(last_rec["omitted_fields"])
    c_v2_path.write_text(orig_c_v2_text, encoding="utf-8")

    # 8. Negative cases: cross-project, wrong parent, root with --parent, symlinked rollout, malformed JSONL, bad inputs.
    for bad_args in (
        ["rollout", "session", "events", "--project", str(proj_b), c_v2],
        ["rollout", "session", "events", "--project", str(proj_a), p_other],
        ["rollout", "session", "events", "--project", str(proj_a), "--parent", p_v1, c_v2],
        ["rollout", "session", "events", "--project", str(proj_a), "--parent", p_v1, p_v2],
        ["rollout", "session", "events", "--project", str(proj_a), "--cursor", "bad", c_v2],
        ["rollout", "session", "events", "--project", str(proj_a), "--limit", "0", c_v2],
        ["rollout", "session", "events", "--project", str(proj_a), c_v2[:8]],
        ["rollout", "session", "events", "--project", str(proj_a), "019d0000-0000-7000-8000-000000000099"],
    ):
        res = run_cli(["codex", *bad_args], env=fx.env, cwd=proj_a)
        assert res.returncode != 0 and not res.stdout, (bad_args, res.returncode, res.stdout, res.stderr)
        assert "BETA_SECRET_PROMPT" not in res.stderr and "V2_TASK_ASSIGN_1" not in res.stderr

    # Replace child rollout with a symlink -> must fail closed.
    target_outside = fx.root / "outside.jsonl"
    target_outside.write_text(c_v2_path.read_text(encoding="utf-8"), encoding="utf-8")
    c_v2_path.unlink()
    c_v2_path.symlink_to(target_outside)
    sym_res = run_cli(["codex", "rollout", "session", "events", "--project", str(proj_a), c_v2], env=fx.env, cwd=proj_a)
    assert sym_res.returncode != 0 and not sym_res.stdout, (sym_res.stdout, sym_res.stderr)

    # Restore regular file and append malformed JSON line -> must fail closed.
    c_v2_path.unlink()
    c_v2_path.write_text(target_outside.read_text(encoding="utf-8") + "{corrupt-json\n", encoding="utf-8")
    bad_json_res = run_cli(["codex", "rollout", "session", "events", "--project", str(proj_a), c_v2], env=fx.env, cwd=proj_a)
    assert bad_json_res.returncode != 0 and not bad_json_res.stdout, (bad_json_res.stdout, bad_json_res.stderr)

    trace_lines = [json.loads(line) for line in trace_file.read_text(encoding="utf-8").splitlines() if line.strip()]
    assert rollout_v2_json["meta"] in trace_lines
